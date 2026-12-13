use std::borrow::Cow;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::disk::tree;

use super::{Action, Fault, Patch, Record, Usage, refusal};

fn storage(error: impl std::fmt::Display) -> Fault {
    Fault::new(
        "quota_storage",
        format!("Could not access the quota ledger: {error}"),
    )
}

#[derive(Default, Deserialize)]
struct UsageSnapshot {
    usage: Vec<Daily>,
}

#[derive(Default, Deserialize)]
struct SnapshotRaw<'a> {
    usage: Vec<Daily>,
    #[serde(borrow)]
    reservations: RawEntries<'a>,
}

/// Zero-copy string key: `serde_json` calls `visit_borrowed_str` only when the JSON string contains no escapes, so
/// `Cow::Borrowed` avoids allocating a string for each lookup candidate.
struct JsonKey<'a>(Cow<'a, str>);

impl<'de: 'a, 'a> Deserialize<'de> for JsonKey<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeyVisitor;
        impl<'de> Visitor<'de> for KeyVisitor {
            type Value = JsonKey<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string")
            }
            fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
                Ok(JsonKey(Cow::Borrowed(v)))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(JsonKey(Cow::Owned(v.to_owned())))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(JsonKey(Cow::Owned(v)))
            }
        }
        deserializer.deserialize_str(KeyVisitor)
    }
}

/// Reservation map kept as borrowed raw JSON entries so untouched receipts avoid struct parsing, float decoding,
/// SipHash hashing and re-serialization on every mutation.
#[derive(Default)]
struct RawEntries<'a>(Vec<(Cow<'a, str>, &'a RawValue)>);

impl<'de: 'a, 'a> Deserialize<'de> for RawEntries<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EntriesVisitor;
        impl<'de> Visitor<'de> for EntriesVisitor {
            type Value = RawEntries<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map of reservation receipts")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::with_capacity(map.size_hint().unwrap_or(0));
                while let Some((JsonKey(key), value)) =
                    map.next_entry::<JsonKey<'de>, &'de RawValue>()?
                {
                    entries.push((key, value));
                }
                Ok(RawEntries(entries))
            }
        }
        deserializer.deserialize_map(EntriesVisitor)
    }
}

#[derive(Deserialize, Serialize)]
struct Daily {
    pairing: f64,
    day: String,
    requests: u64,
    tokens: u64,
}

#[derive(Deserialize, Serialize)]
struct Receipt {
    attempt: String,
    pairing: f64,
    day: String,
    requests: u64,
    refunded: bool,
}

fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>, Fault> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(storage(e)),
    }
}

fn read_usage(path: &Path) -> Result<Option<UsageSnapshot>, Fault> {
    match read_bytes(path)? {
        Some(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(storage),
        None => Ok(None),
    }
}

pub(super) fn latest(path: &Path, pairing: f64) -> Result<Option<Usage>, Fault> {
    let Some(snapshot) = read_usage(path)? else {
        return Ok(None);
    };
    Ok(snapshot
        .usage
        .into_iter()
        .filter(|r| r.pairing == pairing)
        .max_by(|a, b| a.day.cmp(&b.day))
        .map(|r| Usage {
            day: r.day,
            requests: r.requests,
            tokens: r.tokens,
        }))
}

fn day_mut<'a>(usage: &'a mut Vec<Daily>, record: &Record, day: &str) -> &'a mut Daily {
    if let Some(index) = usage
        .iter()
        .position(|r| r.pairing == record.pairing && r.day == day)
    {
        return &mut usage[index];
    }
    let seed = record.usage.as_ref().filter(|u| u.day == day);
    usage.push(Daily {
        pairing: record.pairing,
        day: day.to_owned(),
        requests: seed.map_or(0, |u| u.requests),
        tokens: seed.map_or(0, |u| u.tokens),
    });
    usage.last_mut().expect("just inserted")
}

fn add(count: u64, n: u64) -> Result<u64, Fault> {
    count
        .checked_add(n)
        .filter(|n| i64::try_from(*n).is_ok())
        .ok_or_else(|| storage("usage exceeds the supported range"))
}

impl Daily {
    fn projection(&self) -> Patch {
        Patch {
            usage: Some(Some(
                json!({ "day": self.day, "requests": self.requests, "tokens": self.tokens }),
            )),
            limits: None,
        }
    }

    fn charge(&mut self, requests: u64, tokens: u64) -> Result<Patch, Fault> {
        self.requests = add(self.requests, requests)?;
        self.tokens = add(self.tokens, tokens)?;
        Ok(self.projection())
    }
}

fn write_snapshot(
    writer: &mut impl Write,
    saved: &[u8],
    usage: &[Daily],
    entries: &[(Cow<'_, str>, &RawValue)],
    replaced: Option<(usize, &Receipt)>,
    appended: Option<(&str, &Receipt)>,
) -> io::Result<()> {
    writer.write_all(br#"{"usage":"#)?;
    serde_json::to_writer(&mut *writer, usage)?;
    writer.write_all(br#","reservations":{"#)?;
    if let (Some((key, first)), Some((_, last))) = (entries.first(), entries.last()) {
        // RawValue borrows the original bytes in map order. Re-encode only the first key
        // (it may have been unescaped), then stream the entire span including intervening
        // commas and keys straight to the buffered file, splitting only at a refund.
        serde_json::to_writer(&mut *writer, key)?;
        writer.write_all(b":")?;
        let offset = |raw: &RawValue| raw.get().as_ptr().addr() - saved.as_ptr().addr();
        let mut start = offset(first);
        if let Some((index, receipt)) = replaced {
            let old = entries[index].1;
            writer.write_all(&saved[start..offset(old)])?;
            serde_json::to_writer(&mut *writer, receipt)?;
            start = offset(old) + old.get().len();
        }
        writer.write_all(&saved[start..offset(last) + last.get().len()])?;
    }
    if let Some((key, receipt)) = appended {
        if !entries.is_empty() {
            writer.write_all(b",")?;
        }
        serde_json::to_writer(&mut *writer, key)?;
        writer.write_all(b":")?;
        serde_json::to_writer(&mut *writer, receipt)?;
    }
    writer.write_all(b"}}")
}

pub(super) fn apply(
    path: &Path,
    record: Record,
    action: Action<'_>,
    day: &str,
) -> Result<(Value, Patch), Fault> {
    if let Action::View = action {
        let mut snapshot = read_usage(path)?.unwrap_or_default();
        let row = day_mut(&mut snapshot.usage, &record, day);
        return Ok((
            json!({"limits": record.limits.json(), "usage": {"requests": row.requests, "tokens": row.tokens}}),
            Patch::default(),
        ));
    }

    let dir = path.parent().expect("quota snapshot has a store directory");
    tree::make_dirs(dir, 0o700).map_err(|e| storage(e.message))?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    // The data file changes inode on every commit. Never replace or remove its lock.
    let lock = options.open(path.with_extension("lock")).map_err(storage)?;
    #[cfg(test)]
    let skip_lock = super::tests::skip_lock(path);
    #[cfg(not(test))]
    let skip_lock = false;
    if !skip_lock {
        lock.lock().map_err(storage)?;
    }
    let saved_bytes = read_bytes(path)?;
    #[cfg(unix)]
    if saved_bytes.is_none() {
        // Our store directory may just have been created, even by a concurrent writer.
        tree::sync_dir(dir.parent().expect("quota store has a userData directory"))
            .map_err(storage)?;
    }
    let mut snapshot: SnapshotRaw<'_> = match &saved_bytes {
        Some(bytes) => serde_json::from_slice(bytes).map_err(storage)?,
        None => SnapshotRaw::default(),
    };
    #[cfg(test)]
    super::tests::after_read(path);

    let mut replaced: Option<(usize, Receipt)> = None;
    let mut appended: Option<(&str, Receipt)> = None;

    let (answer, patch) = match action {
        Action::Reserve {
            id,
            attempt,
            requests,
        } => {
            if let Some((_, raw)) = snapshot.reservations.0.iter().rfind(|(k, _)| k == id) {
                let r: Receipt = serde_json::from_str(raw.get()).map_err(storage)?;
                let active = !r.refunded && r.pairing == record.pairing;
                let answer = if active && r.attempt == attempt && r.requests == requests {
                    // A previous rename can be visible even if its directory sync failed.
                    #[cfg(unix)]
                    tree::sync_dir(dir).map_err(storage)?;
                    json!({"ok": true})
                } else {
                    json!({"ok": false, "refusal": "duplicate", "charged": active && r.requests != 0})
                };
                return Ok((answer, Patch::default()));
            }
            let patch = if requests == 0 {
                Patch::default()
            } else {
                let row = day_mut(&mut snapshot.usage, &record, day);
                if let Some(reason) = refusal(record.limits, row.requests, row.tokens, requests) {
                    return Ok((json!({"ok": false, "refusal": reason}), Patch::default()));
                }
                row.charge(requests, 0)?
            };
            appended = Some((
                id,
                Receipt {
                    attempt: attempt.to_owned(),
                    pairing: record.pairing,
                    day: day.to_owned(),
                    requests,
                    refunded: false,
                },
            ));
            (json!({"ok": true}), patch)
        }
        Action::Refund { id } => {
            let Some((idx, (_, raw))) = snapshot
                .reservations
                .0
                .iter()
                .enumerate()
                .rfind(|(_, (k, _))| k == id)
            else {
                return Ok((Value::Null, Patch::default()));
            };
            let mut r: Receipt = serde_json::from_str(raw.get()).map_err(storage)?;
            if r.refunded {
                #[cfg(unix)]
                tree::sync_dir(dir).map_err(storage)?;
                return Ok((Value::Null, Patch::default()));
            }
            let mut patch = Patch::default();
            if r.requests != 0 {
                let row = snapshot
                    .usage
                    .iter_mut()
                    .find(|row| row.pairing == r.pairing && row.day == r.day)
                    .ok_or_else(|| storage("missing usage for reservation"))?;
                row.requests = row
                    .requests
                    .checked_sub(r.requests)
                    .ok_or_else(|| storage("reservation exceeds recorded usage"))?;
                if r.pairing == record.pairing && r.day == day {
                    patch = row.projection();
                }
            }
            r.refunded = true;
            replaced = Some((idx, r));
            (Value::Null, patch)
        }
        Action::Record { requests, tokens } => {
            let patch = day_mut(&mut snapshot.usage, &record, day).charge(requests, tokens)?;
            (Value::Null, patch)
        }
        Action::SetLimits(_) | Action::View => unreachable!("not a ledger mutation"),
    };
    tree::write_durable(path, |writer| {
        write_snapshot(
            writer,
            saved_bytes.as_deref().unwrap_or_default(),
            &snapshot.usage,
            &snapshot.reservations.0,
            replaced.as_ref().map(|(idx, r)| (*idx, r)),
            appended.as_ref().map(|(k, r)| (*k, r)),
        )?;
        #[cfg(test)]
        super::tests::before_commit(path)?;
        Ok(())
    })
    .map_err(|e| storage(e.message))?;
    drop(lock); // Release the next writer before freeing the snapshot and its index.
    Ok((answer, patch))
}
