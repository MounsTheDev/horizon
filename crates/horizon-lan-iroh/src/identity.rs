//! The secret key a world shares under, kept in the world's own folder.
//!
//! The key *is* the address (see [`crate::address`]): keeping it means a
//! world reopened tomorrow has the address a friend pasted into Direct
//! Connection today. Losing it costs a new address and nothing else, so a
//! damaged file is replaced rather than blocking the share.
//!
//! The file is `lan-iroh.key` in the world's folder: 32 raw bytes, readable
//! by its owner only. It is written through a temporary file and renamed,
//! so a crash mid-write leaves the old key rather than half a new one.
use iroh::SecretKey;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// The key file's name, inside the world's folder.
pub const KEY_FILE: &str = "lan-iroh.key";

/// What went wrong opening a world's identity.
#[derive(Debug)]
pub enum IdentityError {
    /// The folder couldn't be created, read or written.
    Io(io::Error),
    /// The file exists but isn't 32 bytes. The message says what happened
    /// to it, so the player can decide whether to keep it.
    Malformed { path: PathBuf, len: usize },
}

impl std::fmt::Display for IdentityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Malformed { path, len } => write!(
                f,
                "{} is {len} bytes, not a 32-byte key",
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string())
            ),
        }
    }
}
impl std::error::Error for IdentityError {}
impl From<io::Error> for IdentityError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Where a world keeps its share key.
pub fn key_path(world_dir: &Path) -> PathBuf {
    world_dir.join(KEY_FILE)
}

/// The world's key, made now if the world never shared before.
///
/// `replace` takes a lost or damaged key (`true` when a file was there and
/// couldn't be used) and answers whether to make a new one: a player who
/// wants to keep a corrupt file says no, and the share fails instead of
/// silently changing the world's address.
pub fn load_or_create(
    world_dir: &Path,
    replace: &mut dyn FnMut(&IdentityError) -> bool,
) -> Result<(SecretKey, bool), IdentityError> {
    let path = key_path(world_dir);
    let mut created = false;
    let key = match fs::read(&path) {
        Ok(bytes) => match <[u8; 32]>::try_from(bytes.as_slice()) {
            Ok(raw) => SecretKey::from_bytes(&raw),
            Err(_) => {
                let err = IdentityError::Malformed {
                    path: path.clone(),
                    len: bytes.len(),
                };
                if !replace(&err) {
                    return Err(err);
                }
                created = true;
                generate(&path)?
            }
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            created = true;
            generate(&path)?
        }
        Err(e) => return Err(IdentityError::Io(e)),
    };
    // A key that was already there is the same address as last time.
    Ok((key, created))
}

/// Write a fresh key for `path`, returning it.
fn generate(path: &Path) -> Result<SecretKey, IdentityError> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        fs::create_dir_all(dir)?;
    }
    let key = SecretKey::generate();
    let temp = path.with_extension("key.tmp");
    fs::write(&temp, key.to_bytes())?;
    restrict(&temp)?;
    fs::rename(&temp, path)?;
    Ok(key)
}

/// Keep the key for its owner only. Windows' ACLs are left to the profile's
/// own permissions: a per-file owner-only ACL needs an `icacls` call per
/// write, and the folder is under the player's profile either way.
#[cfg(unix)]
fn restrict(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}
#[cfg(not(unix))]
fn restrict(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// A world's identity: its key and where it is kept.
#[derive(Clone, Debug)]
pub struct Identity {
    pub key: SecretKey,
    pub path: PathBuf,
    /// This run made the key (the world never shared before).
    pub created: bool,
}

impl Identity {
    /// The identity in `world_dir`, made now if it isn't there.
    pub fn open(world_dir: &Path) -> Result<Self, IdentityError> {
        Self::open_with(world_dir, &mut |_| true)
    }

    /// The identity in `world_dir`, asking what to do about a damaged file.
    pub fn open_with(
        world_dir: &Path,
        replace: &mut dyn FnMut(&IdentityError) -> bool,
    ) -> Result<Self, IdentityError> {
        let (key, created) = load_or_create(world_dir, replace)?;
        Ok(Self {
            key,
            path: key_path(world_dir),
            created,
        })
    }

    /// This world's address, with no relay yet (iroh's lookup finds it).
    pub fn address(&self) -> crate::address::ShareAddress {
        crate::address::ShareAddress::new(self.key.public(), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A folder of its own per test, under the system temp dir.
    fn temp_world(name: &str) -> PathBuf {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "horizon-lan-iroh-{name}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_world_gets_a_key_the_first_time() {
        let dir = temp_world("first");
        let id = Identity::open(&dir).unwrap();
        assert!(id.created);
        assert!(id.path.exists());
        assert_eq!(fs::read(&id.path).unwrap().len(), 32);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_key_survives_a_reopen_so_the_address_is_the_same() {
        let dir = temp_world("reopen");
        let first = Identity::open(&dir).unwrap();
        let second = Identity::open(&dir).unwrap();
        assert!(!second.created);
        assert_eq!(first.key.to_bytes(), second.key.to_bytes());
        assert_eq!(first.address().label(), second.address().label());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_worlds_get_different_addresses() {
        let a = Identity::open(&temp_world("a")).unwrap();
        let b = Identity::open(&temp_world("b")).unwrap();
        assert_ne!(a.address().label(), b.address().label());
    }

    #[test]
    fn a_damaged_key_is_reported_with_its_length() {
        let dir = temp_world("damaged");
        fs::write(key_path(&dir), b"too short").unwrap();
        let mut asked = 0;
        let err = Identity::open_with(&dir, &mut |_| {
            asked += 1;
            false
        })
        .unwrap_err();
        assert_eq!(asked, 1, "the player is asked once");
        match err {
            IdentityError::Malformed { len, .. } => assert_eq!(len, 9),
            other => panic!("{other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_key_is_replaced_when_the_player_says_so() {
        let dir = temp_world("replace");
        fs::write(key_path(&dir), b"junk").unwrap();
        let id = Identity::open(&dir).unwrap();
        assert!(id.created);
        assert_eq!(fs::read(&id.path).unwrap().len(), 32);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_key_file_is_written_to_a_folder_that_does_not_exist_yet() {
        let dir = temp_world("nested").join("saves").join("world");
        let id = Identity::open(&dir).unwrap();
        assert!(id.path.exists());
        let _ = fs::remove_dir_all(dir.parent().unwrap().parent().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn the_key_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_world("mode");
        let id = Identity::open(&dir).unwrap();
        let mode = fs::metadata(&id.path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = fs::remove_dir_all(&dir);
    }
}
