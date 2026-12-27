use serde_json::Value;
use sha2::{Digest, Sha256};

const SKILLS: [&str; 4] = ["deep-interview", "ralplan", "ultragoal", "team"];
const OWNERS: [&str; 3] = ["gjc-state-cli", "gjc-runtime", "gjc-hook"];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Receipt {
    Valid,
    Legacy,
    Malformed,
    Missing,
    ChecksumMismatch,
}

impl Receipt {
    pub fn code(self) -> Option<&'static str> {
        match self {
            Self::Valid | Self::Legacy => None,
            Self::Malformed => Some("DI_RECEIPT_MALFORMED"),
            Self::Missing => Some("DI_RECEIPT_MISSING"),
            Self::ChecksumMismatch => Some("DI_RECEIPT_CHECKSUM_MISMATCH"),
        }
    }
}

pub(crate) fn canonical_sha256(value: &Value) -> String {
    hex::encode(Sha256::digest(canonical(value)))
}

fn canonical(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", items.join(","))
        }
        Value::Object(map) => {
            let mut fields: Vec<(&String, &Value)> = map.iter().collect();
            fields.sort_by_key(|(key, _)| *key);
            let fields: Vec<String> = fields
                .into_iter()
                .map(|(key, value)| format!("{}:{}", Value::from(key.as_str()), canonical(value)))
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        scalar => scalar.to_string(),
    }
}

pub fn content_sha256(envelope: &Value) -> String {
    let mut covered = envelope.clone();
    if let Some(receipt) = covered.get_mut("receipt").and_then(Value::as_object_mut) {
        receipt.remove("content_sha256");
    }
    canonical_sha256(&covered)
}

fn resolved(path: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts
}

fn is_timestamp(text: &str) -> bool {
    let Some((date, time)) = text.strip_suffix('Z').and_then(|t| t.split_once('T')) else {
        return false;
    };
    let (time, fraction) = time.split_once('.').unwrap_or((time, "0"));
    let within = |text: &str, separator: char, bounds: [(usize, u32, u32); 3]| {
        let parts: Vec<&str> = text.split(separator).collect();
        parts.len() == 3
            && parts.iter().zip(bounds).all(|(part, (width, low, high))| {
                part.len() == width
                    && part.bytes().all(|byte| byte.is_ascii_digit())
                    && part.parse().is_ok_and(|n: u32| (low..=high).contains(&n))
            })
    };
    within(date, '-', [(4, 0, 9999), (2, 1, 12), (2, 1, 31)])
        && within(time, ':', [(2, 0, 23), (2, 0, 59), (2, 0, 59)])
        && !fraction.is_empty()
        && fraction.bytes().all(|byte| byte.is_ascii_digit())
}

pub fn verify(envelope: &Value, path: &str) -> Receipt {
    let Some(fields) = envelope.as_object() else {
        return Receipt::Malformed;
    };
    let Some(receipt) = fields.get("receipt") else {
        let native = envelope["skill"] == "deep-interview"
            && (envelope["schema_version"] == 1 || envelope["state"]["schema_version"] == 1);
        return if native {
            Receipt::Missing
        } else {
            Receipt::Legacy
        };
    };
    let checksum = &receipt["content_sha256"];
    let one_of =
        |value: &Value, allowed: &[&str]| value.as_str().is_some_and(|v| allowed.contains(&v));
    let dated = |value: &Value| value.as_str().is_some_and(is_timestamp);
    let well_formed = receipt["version"] == 1
        && receipt["skill"] == envelope["skill"]
        && one_of(&receipt["skill"], &SKILLS)
        && one_of(&receipt["owner"], &OWNERS)
        && one_of(&receipt["status"], &["fresh", "stale"])
        && ["command", "state_path", "storage_path", "mutation_id"]
            .iter()
            .all(|field| receipt[field].is_string())
        && dated(&receipt["mutated_at"])
        && dated(&receipt["fresh_until"])
        && dated(&checksum["computed_at"])
        && checksum["algorithm"] == "sha256"
        && checksum["covered_path"]
            .as_str()
            .is_some_and(|covered| resolved(covered) == resolved(path));
    let digest = checksum["value"].as_str().filter(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    });
    match digest {
        Some(digest) if well_formed => {
            if content_sha256(envelope) == digest {
                Receipt::Valid
            } else {
                Receipt::ChecksumMismatch
            }
        }
        _ => Receipt::Malformed,
    }
}
