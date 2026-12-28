//! Only the synthetic pair from agentctl/service/attach_tests.rs. Older tests
//! used the PID alone. A killed TempDir owner can also leave a random suffix.
//! Neither form authorizes removing a real outbox or a partial attachment set.
use super::{Candidate, Origin, Scan, entry, plan, skipped, worker};
use serde_json::{Value, json};
use std::{
    fs::{File, Metadata},
    io::{self, Read},
    os::{
        fd::{AsRawFd, RawFd},
        unix::fs::MetadataExt,
    },
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const PREFIX: &str = "attach-device-";
const INVALID: &str = "unproven_fixture";
// SHA-256 names of the only four permitted byte sequences. The test computes
// them independently from the producer's bytes. Compare every byte below.
const DIGESTS: [[&str; 2]; 2] = [
    [
        "5d6e8045d1d3d73bd0e91b1056333c255ffdaecc3c8fad4bfe4b86877fc0664c",
        "d9e4b78d98ea01964948e8bb479a8a8a8279e8a0c599343b7f392f6e575efd47",
    ],
    [
        "0de5969390db71174473627f4ab7f7fe3ac6ea96bdd862df75109bf77e4ca44f",
        "34dbfb4fc9315a98dd87eb6a15f060bfcc3abfd9e0bbb8b3c136a8c36153fb73",
    ],
];

pub(super) fn private(parent: &File) -> Result<(), &'static str> {
    let meta = parent.metadata().map_err(|_| "unreadable")?;
    if meta.uid() != crate::sys::own_uid() || meta.mode() & 0o022 != 0 {
        return Err("untrusted_temp_root");
    }
    Ok(())
}

pub(super) fn discover(temp: &Path, cutoff: SystemTime, scan: &mut Scan) {
    let Ok(parent) = entry::directory(temp) else {
        return skipped(&mut scan.summary, "unreadable");
    };
    if let Err(reason) = private(&parent) {
        return skipped(&mut scan.summary, reason);
    }
    let Some(names) = plan::children(&parent) else {
        return skipped(&mut scan.summary, "unreadable");
    };
    for name in names {
        let Some(tail) = name.to_str().and_then(|s| s.strip_prefix(PREFIX)) else {
            continue;
        };
        let Some(fixture) = Fixture::parse(tail) else {
            scan.summary.keep(INVALID);
            continue;
        };
        scan.add(fixture.abandoned().and_then(|()| {
            Candidate::discover(
                &parent,
                temp.join(name),
                cutoff,
                Origin::DeviceFixture(fixture),
            )
        }));
    }
}

#[derive(Clone, Copy)]
pub(super) struct Fixture {
    pid: u32,
    inline: usize,
}

impl Fixture {
    fn parse(tail: &str) -> Option<Self> {
        let (mode, owner) = tail.split_once('-')?;
        let inline = match mode {
            "0" => 0,
            "1" => 1,
            _ => return None,
        };
        let pid = worker::pid(owner).or_else(|| worker::owner(Path::new(owner)))?;
        Some(Self { pid, inline })
    }

    pub(super) fn abandoned(self) -> Result<(), &'static str> {
        if crate::sys::alive(self.pid) || !matches!(crate::sys::group_empty(self.pid), Ok(true)) {
            return Err("fixture_active");
        }
        Ok(())
    }

    fn size(self) -> usize {
        [10, 7][self.inline] * 1024 * 1024
    }

    // Recreate the exact compact record with only its clock readings variable.
    // Comparing the wire bytes also rejects duplicates, added fields and text.
    fn outbox(self, bytes: &[u8], cutoff: SystemTime) -> Option<()> {
        let data: Value = serde_json::from_slice(bytes).ok()?;
        let row = &data[0];
        let at = row["at"].as_u64()?;
        if UNIX_EPOCH.checked_add(Duration::from_millis(at))? > cutoff {
            return None;
        }
        let mut images = Vec::new();
        let mut files = Vec::new();
        let mut lines = Vec::new();
        let mut earliest = 1_000_000_000_000;
        for (i, &sha) in DIGESTS[self.inline].iter().enumerate() {
            let name = format!("{}{}.png", ["p", "s"][self.inline], i + 1);
            let mut reference = json!({
                "sha256":sha,"name":name,"mimeType":"image/png","size":self.size()
            });
            if i < self.inline {
                images.push(reference);
            } else {
                let time = row["attachments"]["files"][files.len()]["landedAt"].as_u64()?;
                if !(earliest..=at).contains(&time) {
                    return None;
                }
                earliest = time;
                let path = format!("/up/{name}");
                lines.push(format!("Attached: {path}"));
                reference["path"] = path.into();
                reference["landedAt"] = time.into();
                files.push(reference);
            }
        }
        let message = format!(
            "<momo-agent-message from=\"a\" session=\"1\">\nlook\n\n{}\n\n[momo dispatch d1: report with momo_report, dispatch \"d1\"]\n</momo-agent-message>",
            lines.join("\n")
        );
        let expected = json!([{
            "mark":"[momo dispatch d1:","dispatch":1,"sessionPath":"/s/b_1.jsonl",
            "device":"dev-1","from":"/s/a_1.jsonl","body":"look","message":message,
            "attachments":{"images":images,"files":files},"streamingBehavior":"steer",
            "at":at,"instance":"tab:b"
        }]);
        (expected.to_string().as_bytes() == bytes).then_some(())
    }
}

#[derive(Clone, Copy)]
pub(super) enum Part {
    Root(Fixture),
    Store(Fixture),
    Outbox(Fixture),
    Image(Fixture, usize),
}

impl Part {
    pub(super) fn child(self, name: &str, directory: bool) -> Option<Self> {
        match (self, name, directory) {
            (Self::Root(f), "agent-attachments", true) => Some(Self::Store(f)),
            (Self::Root(f), "send-outbox.json", false) => Some(Self::Outbox(f)),
            (Self::Store(f), digest, false) => DIGESTS[f.inline]
                .iter()
                .position(|&hash| hash == digest)
                .map(|i| Self::Image(f, i)),
            _ => None,
        }
    }
}

fn image(mut file: &File, size: usize, i: usize) -> io::Result<bool> {
    let mut header = [0; 12];
    file.read_exact(&mut header)?;
    if &header[..11] != b"\x89PNG\r\n\x1a\n\x01\x02\x03" || header[11] != [b'1', b'2'][i] {
        return Ok(false);
    }
    let mut buffer = [0; 32 * 1024];
    let mut rest = size - header.len();
    while rest > 0 {
        let n = rest.min(buffer.len());
        file.read_exact(&mut buffer[..n])?;
        if buffer[..n] != [7; 32 * 1024][..n] {
            return Ok(false);
        }
        rest -= n;
    }
    Ok(true)
}

// Keep all five handles and file locks until unlink. A late write, chmod,
// hard link or replacement also changes ctime even with a restored mtime.
#[derive(Default)]
pub(super) struct Evidence(Vec<(File, i64, i64)>);

impl Evidence {
    pub(super) fn check(
        &mut self,
        part: Part,
        mut file: &File,
        meta: &Metadata,
        cutoff: SystemTime,
        exempt: &mut Vec<RawFd>,
    ) -> Result<(), &'static str> {
        let mode = meta.mode() & 0o7777;
        let valid = match part {
            Part::Root(_) => matches!(mode, 0o755 | 0o700),
            Part::Store(_) => mode == 0o700,
            _ => mode == 0o600 && meta.nlink() == 1,
        };
        if !valid || meta.uid() != crate::sys::own_uid() {
            return Err(INVALID);
        }
        let changed = Duration::new(
            meta.ctime().try_into().map_err(|_| INVALID)?,
            meta.ctime_nsec().try_into().map_err(|_| INVALID)?,
        );
        if UNIX_EPOCH
            .checked_add(changed)
            .is_none_or(|time| time > cutoff)
            || meta.created().map_err(|_| "unreadable")? > cutoff
            || meta.modified().map_err(|_| "unreadable")? > cutoff
        {
            return Err("recent");
        }
        let held = file.try_clone().map_err(|_| "unreadable")?;
        if meta.is_file() {
            held.try_lock().map_err(|_| "fixture_busy")?;
        }
        exempt.push(held.as_raw_fd());
        self.0.push((held, meta.ctime(), meta.ctime_nsec()));
        match part {
            Part::Outbox(f) => {
                let mut record = vec![0; [783, 713][f.inline]];
                if meta.len() != record.len() as u64 {
                    return Err(INVALID);
                }
                file.read_exact(&mut record).map_err(|_| "unreadable")?;
                f.outbox(&record, cutoff).ok_or(INVALID)?;
            }
            Part::Image(f, i) => {
                if meta.len() != f.size() as u64
                    || !image(file, f.size(), i).map_err(|_| "unreadable")?
                {
                    return Err(INVALID);
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn unchanged(&self) -> bool {
        self.0.iter().all(|(file, sec, nanos)| {
            file.metadata()
                .is_ok_and(|m| m.ctime() == *sec && m.ctime_nsec() == *nanos)
        })
    }
}
