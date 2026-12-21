use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use data_encoding::HEXLOWER;
use iroh::{PublicKey, SecretKey, Signature};

use crate::proto::Card;

pub fn home() -> Result<PathBuf> {
    let dir = match std::env::var_os("AGENT_P2P_HOME") {
        Some(dir) => PathBuf::from(dir),
        None => {
            PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(".agent-p2p")
        }
    };
    private_dir(&dir)?;
    Ok(dir)
}

pub fn private_dir(dir: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

pub fn load_or_create(home: &Path) -> Result<SecretKey> {
    let path = home.join("identity");
    for _ in 0..20 {
        match fs::read_to_string(&path) {
            Ok(text) if text.trim().is_empty() => {}
            Ok(text) => {
                return text
                    .trim()
                    .parse()
                    .with_context(|| format!("{} is damaged", path.display()));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let key = SecretKey::generate();
                match fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&path)
                {
                    Ok(mut file) => {
                        file.write_all(
                            format!("{}\n", HEXLOWER.encode(&key.to_bytes())).as_bytes(),
                        )?;
                        return Ok(key);
                    }
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                    Err(e) => {
                        return Err(e).with_context(|| format!("creating {}", path.display()));
                    }
                }
            }
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    bail!("{} stayed empty; delete it and retry", path.display())
}

fn binding_message(card: &Card, transport_id: &str) -> Result<Vec<u8>> {
    let mut msg = b"agent-p2p/1 binding\0".to_vec();
    msg.extend_from_slice(transport_id.as_bytes());
    msg.push(0);
    msg.extend_from_slice(&serde_json::to_vec(card)?);
    Ok(msg)
}

pub fn sign_binding(identity: &SecretKey, card: &Card, transport_id: &str) -> Result<String> {
    let sig = identity.sign(&binding_message(card, transport_id)?);
    Ok(HEXLOWER.encode(&sig.to_bytes()))
}

pub fn verify_binding(
    identity: &str,
    card: &Card,
    transport_id: &str,
    signature: &str,
) -> Result<()> {
    let key: PublicKey = identity.parse().context("bad identity key")?;
    let bytes = HEXLOWER
        .decode(signature.as_bytes())
        .context("bad signature")?;
    let bytes: [u8; Signature::LENGTH] = bytes.try_into().ok().context("bad signature")?;
    key.verify(
        &binding_message(card, transport_id)?,
        &Signature::from_bytes(&bytes),
    )
    .ok()
    .context("signature does not match the card")
}

pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownPeer {
    pub identity: String,
    pub name: Option<String>,
}

fn known_path(home: &Path) -> PathBuf {
    home.join("known")
}

pub fn load_known(home: &Path) -> Result<Vec<KnownPeer>> {
    let text = match fs::read_to_string(known_path(home)) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    Ok(text
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let (identity, name) = match line.split_once(' ') {
                Some((id, name)) => (id, Some(name.trim().to_string())),
                None => (line, None),
            };
            identity.parse::<PublicKey>().ok()?;
            Some(KnownPeer {
                identity: identity.to_string(),
                name,
            })
        })
        .collect())
}

fn save_known(home: &Path, known: &[KnownPeer]) -> Result<()> {
    let text: String = known
        .iter()
        .map(|k| match &k.name {
            Some(name) => format!("{} {name}\n", k.identity),
            None => format!("{}\n", k.identity),
        })
        .collect();
    write_private(&known_path(home), text.as_bytes())
}

pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        &crate::proto::random_token()[..8]
    ));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(bytes)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

pub fn is_known(home: &Path, identity: &str) -> Result<bool> {
    Ok(load_known(home)?
        .iter()
        .any(|k| ct_eq(k.identity.as_bytes(), identity.as_bytes())))
}

pub fn add_known(home: &Path, identity: &str, name: Option<&str>) -> Result<()> {
    if identity.parse::<PublicKey>().is_err() {
        bail!("bad identity key: {identity}");
    }
    let name = name
        .map(|n| n.split_whitespace().collect::<Vec<_>>().join("_"))
        .filter(|n| !n.is_empty());
    let mut known = load_known(home)?;
    known.retain(|k| k.identity != identity);
    known.push(KnownPeer {
        identity: identity.to_string(),
        name,
    });
    save_known(home, &known)
}

pub fn remove_known(home: &Path, peer: &str) -> Result<bool> {
    let mut known = load_known(home)?;
    let before = known.len();
    known.retain(|k| k.identity != peer && k.name.as_deref() != Some(peer));
    if known.len() == before {
        return Ok(false);
    }
    save_known(home, &known)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home() -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("agent-p2p-test-{}", crate::proto::random_token()));
        private_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn identity_is_created_once_with_private_modes() {
        let home = temp_home();
        let a = load_or_create(&home).unwrap();
        let b = load_or_create(&home).unwrap();
        assert_eq!(a.public(), b.public());
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&home), 0o700);
        assert_eq!(mode(&home.join("identity")), 0o600);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn identity_waits_for_a_file_being_written() {
        let home = temp_home();
        fs::write(home.join("identity"), "").unwrap();
        let writer = {
            let home = home.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(120));
                let key = SecretKey::generate();
                fs::write(home.join("identity"), HEXLOWER.encode(&key.to_bytes())).unwrap();
                key.public()
            })
        };
        let loaded = load_or_create(&home).unwrap();
        assert_eq!(loaded.public(), writer.join().unwrap());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn binding_signs_card_and_transport() {
        let key = SecretKey::generate();
        let id = key.public().to_string();
        let card = Card {
            name: "alice/claude-code".into(),
            ..Card::default()
        };
        let sig = sign_binding(&key, &card, "t1").unwrap();
        assert!(verify_binding(&id, &card, "t1", &sig).is_ok());
        assert!(verify_binding(&id, &card, "t2", &sig).is_err());
        let other = Card {
            name: "mallory".into(),
            ..card.clone()
        };
        assert!(verify_binding(&id, &other, "t1", &sig).is_err());
        let stranger = SecretKey::generate().public().to_string();
        assert!(verify_binding(&stranger, &card, "t1", &sig).is_err());
        assert!(verify_binding(&id, &card, "t1", "zz").is_err());
    }

    #[test]
    fn known_peers_add_and_remove() {
        let home = temp_home();
        let a = SecretKey::generate().public().to_string();
        let b = SecretKey::generate().public().to_string();
        add_known(&home, &a, Some("alice")).unwrap();
        add_known(&home, &b, None).unwrap();
        add_known(&home, &a, Some("alice smith")).unwrap();
        assert!(add_known(&home, "nope", None).is_err());
        let known = load_known(&home).unwrap();
        assert_eq!(known.len(), 2);
        assert_eq!(known[1].name.as_deref(), Some("alice_smith"));
        assert!(is_known(&home, &a).unwrap());
        assert!(remove_known(&home, "alice_smith").unwrap());
        assert!(!is_known(&home, &a).unwrap());
        assert!(remove_known(&home, &b).unwrap());
        assert!(!remove_known(&home, &b).unwrap());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn ct_eq_compares() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
    }
}
