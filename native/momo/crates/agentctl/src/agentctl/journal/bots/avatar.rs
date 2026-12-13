//! The host checks profile keys and allocates a face under the same registry lock as the bot's name.
//! The renderer can propose a face from all visible devices, but concurrent creates, CLI and imports
//! need a decision here too. Manual choices are never changed.

use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::Value;

use super::BotRecord;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Palette {
    colors: serde_json::Map<String, Value>,
    shapes: Vec<String>,
    legacy_colors: Vec<String>,
}

static PALETTE: LazyLock<Palette> = LazyLock::new(|| {
    serde_json::from_str(include_str!("bot-avatar.json")).expect("valid bot avatar palette")
});

/// The first draw of the renderer's `bot-face.ts` seededStream (FNV-1a over UTF-16, then xorshift).
/// Count old faces without changing a single saved bot or replacing its exact shade.
fn legacy_color(id: &str) -> &'static str {
    let mut x = id.encode_utf16().fold(0x811c9dc5_u32, |h, unit| {
        (h ^ u32::from(unit)).wrapping_mul(0x01000193)
    });
    if x == 0 {
        x = 0x9e3779b9;
    }
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    let colors = &PALETTE.legacy_colors;
    &colors[((u64::from(x) * colors.len() as u64) >> 32) as usize]
}

#[derive(Default)]
pub(crate) struct Avatar<'a> {
    color: Option<&'a str>,
    shape: Option<&'a str>,
}

impl<'a> Avatar<'a> {
    pub fn parse(request: &'a Value) -> Result<Self, String> {
        let key = |field: &str, valid: fn(&str) -> bool| {
            request
                .get(field)
                .map(|value| {
                    value
                        .as_str()
                        .filter(|s| valid(s))
                        .ok_or_else(|| format!("Invalid {field} preset."))
                })
                .transpose()
        };
        Ok(Self {
            color: key("avatarColor", |c| PALETTE.colors.contains_key(c))?,
            shape: key("avatarShape", |s| {
                PALETTE.shapes.iter().any(|shape| shape == s)
            })?,
        })
    }

    pub fn apply(&self, bot: &mut BotRecord) {
        if let Some(color) = self.color {
            bot.avatar_color = Some(color.to_owned());
        }
        if let Some(shape) = self.shape {
            bot.avatar_shape = Some(shape.to_owned());
        }
    }

    pub fn for_create(self, existing: &[BotRecord], automatic: bool) -> Self {
        if !automatic && self.color.is_some() && self.shape.is_some() {
            return self;
        }
        let mut colors = HashMap::new();
        let mut shapes = HashMap::new();
        let mut pairs = HashMap::new();
        for bot in existing {
            let color = bot
                .avatar_color
                .as_deref()
                .unwrap_or_else(|| legacy_color(&bot.id));
            let shape = bot.avatar_shape.as_deref().unwrap_or("orb");
            *colors.entry(color).or_insert(0usize) += 1;
            *shapes.entry(shape).or_insert(0usize) += 1;
            *pairs.entry((color, shape)).or_insert(0usize) += 1;
        }

        let random = RandomState::new();
        let (color, shape) = PALETTE
            .colors
            .keys()
            .flat_map(|c| PALETTE.shapes.iter().map(move |s| (c.as_str(), s.as_str())))
            .filter(|&(c, s)| {
                automatic
                    || (self.color.is_none_or(|v| v == c) && self.shape.is_none_or(|v| v == s))
            })
            .min_by_key(|&(c, s)| {
                let count = pairs.get(&(c, s)).copied().unwrap_or(0);
                let color = colors.get(c).copied().unwrap_or(0);
                let shape = shapes.get(s).copied().unwrap_or(0);
                // Keep a preview selected across all visible devices unless a newer local bot took it.
                let preview = self.color == Some(c) && self.shape == Some(s);
                (
                    count,
                    !preview,
                    u8::from(color > 0) + u8::from(shape > 0),
                    color + shape,
                    random.hash_one((c, s)),
                )
            })
            .expect("non-empty avatar palette");
        Self {
            color: Some(color),
            shape: Some(shape),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn avatar_uses_every_axis_then_every_pair_before_repeating() {
        let mut bots = Vec::new();
        let mut colors = HashSet::new();
        let mut shapes = HashSet::new();
        for _ in 0..2 {
            let mut pairs = HashSet::new();
            for _ in 0..48 {
                let choice = Avatar::default().for_create(&bots, true);
                let (c, s) = (choice.color.unwrap(), choice.shape.unwrap());
                if colors.len() < 8 {
                    assert!(colors.insert(c));
                }
                if shapes.len() < 6 {
                    assert!(shapes.insert(s));
                }
                assert!(pairs.insert((c, s)));
                let mut bot = BotRecord::default();
                choice.apply(&mut bot);
                bots.push(bot);
            }
        }
    }

    #[test]
    fn avatar_counts_legacy_orbs_without_migrating_them() {
        assert_eq!(legacy_color("bot-1"), "sage");
        assert_eq!(legacy_color("🐈"), "apricot");
        let bot: BotRecord = serde_json::from_str(r#"{"id":"bot-1"}"#).unwrap();
        let face = Avatar::default().for_create(std::slice::from_ref(&bot), true);
        assert_ne!(face.color, Some("sage"));
        assert_ne!(face.shape, Some("orb"));
        let row = serde_json::to_value(bot).unwrap();
        assert!(row.get("avatarColor").is_none() && row.get("avatarShape").is_none());
    }
}
