//! Private, opaque file storage. No HTTP uploads or database mutations here.
//! The publication service validates image contents before storing and
//! commits metadata only after a successful durable write.
use rand_core::{OsRng, RngCore};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

const DEFAULT_MAX_BYTES: u64 = 2 * 1024 * 1024;
const HARD_MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct MediaStorage {
    root: PathBuf,
    max_upload_bytes: u64,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

pub fn valid_storage_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The public name is never used as a path on disk. Names are case-sensitive;
/// extensions are compared without regard to case.
pub fn media_type(file_name: &str) -> Option<&'static str> {
    if file_name.is_empty() || file_name.len() > 255 || file_name.starts_with('.')
        || !file_name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return None;
    }
    let (_, extension) = file_name.rsplit_once('.')?;
    match extension.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// A cheap defensive check when serving a trusted, previously validated file.
/// This does NOT replace full image decoding/validation at ingestion.
pub fn matches_signature(media_type: &str, data: &[u8]) -> bool {
    match media_type {
        "image/png" => data.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => data.starts_with(b"\xff\xd8\xff"),
        "image/gif" => data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a"),
        "image/webp" => data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP",
        _ => false,
    }
}

fn random_key() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    OsRng.try_fill_bytes(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

impl MediaStorage {
    pub fn from_env() -> io::Result<Self> {
        let root = std::env::var_os("ATTACHMENTS_DIR")
            .unwrap_or_else(|| "attachments-data".into());
        let max_upload_bytes = match std::env::var("ATTACHMENTS_MAX_BYTES") {
            Ok(raw) => raw.parse().map_err(|_| invalid("ATTACHMENTS_MAX_BYTES non valido"))?,
            Err(std::env::VarError::NotPresent) => DEFAULT_MAX_BYTES,
            Err(_) => return Err(invalid("ATTACHMENTS_MAX_BYTES non valido")),
        };
        Self::open(Path::new(&root), Path::new("static"), max_upload_bytes)
    }

    pub fn open(root: &Path, static_root: &Path, max_upload_bytes: u64) -> io::Result<Self> {
        if root.as_os_str().is_empty() || max_upload_bytes == 0 || max_upload_bytes > HARD_MAX_BYTES {
            return Err(invalid("Directory o limite allegati non valido (da 1 a 67108864 byte)"));
        }
        let static_root = static_root.canonicalize()?;
        // Check the canonical existing ancestor before creating anything. This also
        // rejects public-directory aliases even if the final directory is missing.
        let absolute = if root.is_absolute() { root.to_path_buf() } else { std::env::current_dir()?.join(root) };
        if absolute.components().any(|part| matches!(part, Component::ParentDir)) {
            return Err(invalid("Usare un percorso storage senza segmenti .."));
        }
        let mut ancestor = absolute.as_path();
        while !ancestor.exists() {
            ancestor = ancestor.parent().ok_or_else(|| invalid("Percorso storage non valido"))?;
        }
        let suffix = absolute.strip_prefix(ancestor).map_err(|_| invalid("Percorso storage non valido"))?;
        let root = ancestor.canonicalize()?.join(suffix);
        if root.starts_with(&static_root) || static_root.starts_with(&root) {
            return Err(invalid("La directory degli allegati deve essere separata da static/"));
        }
        // Directory creation uses private permissions on Unix for newly created
        // directories; the operator is responsible for existing directories.
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&root)?;
        let root = root.canonicalize()?;
        if root.starts_with(&static_root) || static_root.starts_with(&root) {
            return Err(invalid("La directory degli allegati deve essere separata da static/"));
        }
        Ok(Self { root, max_upload_bytes })
    }

    fn path_for(&self, key: &str) -> io::Result<PathBuf> {
        if !valid_storage_key(key) {
            return Err(invalid("Chiave storage non valida"));
        }
        Ok(self.root.join(key))
    }

    pub(crate) fn max_upload_bytes(&self) -> u64 {
        self.max_upload_bytes
    }

    /// Remove only a newly written, unpublished blob after a definite rollback.
    /// This is deliberately not the public trash or permanent-deletion workflow.
    pub(crate) fn discard_unpublished(&self, key: &str) -> io::Result<()> {
        fs::remove_file(self.path_for(key)?)
    }

    /// Complete a confirmed pending purge. The caller must hold the SQLite
    /// write guard for the still-reserved key; never use on an active blob.
    /// Missing is success: a previous attempt may have unlinked it before
    /// crashing. Sync the directory before allowing the pending row to vanish.
    pub(crate) fn purge_pending_file(&self, key: &str) -> io::Result<()> {
        let path = self.path_for(key)?;
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_file() => {
                match fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(_) => return Err(invalid("Il file da eliminare non è un file regolare")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        #[cfg(unix)]
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }

    /// Write a new immutable blob, never replacing an existing path.
    /// Must be called off the async executor's worker threads.
    /// A crash before metadata commit can leave an orphan; no file is made
    /// public by this method. Do not remove a file after an uncertain SQL commit.
    pub fn store(&self, data: &[u8]) -> io::Result<String> {
        if data.is_empty() || data.len() as u64 > self.max_upload_bytes {
            return Err(invalid("Dimensione del file non consentita"));
        }
        for _ in 0..8 {
            let key = random_key()?;
            let path = self.path_for(&key)?;
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = match options.open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            };
            let written = (|| {
                file.write_all(data)?;
                file.sync_all()?;
                // Persist the directory entry too, before SQLite can refer to it.
                #[cfg(unix)]
                File::open(&self.root)?.sync_all()?;
                Ok::<(), io::Error>(())
            })();
            drop(file);
            if let Err(error) = written {
                // Best-effort cleanup; there has not been any database write.
                let _ = fs::remove_file(&path);
                return Err(error);
            }
            return Ok(key);
        }
        Err(io::Error::new(io::ErrorKind::AlreadyExists, "Impossibile assegnare una chiave univoca"))
    }

    /// Read exactly the recorded size, with a separate absolute safety bound.
    /// Lowering the upload limit must not hide previously published images.
    /// The storage directory is trusted, not writable by wiki users.
    pub fn read(&self, key: &str, expected_size: i64) -> io::Result<Vec<u8>> {
        let expected_size = u64::try_from(expected_size).map_err(|_| invalid("Dimensione non valida"))?;
        if expected_size == 0 || expected_size > HARD_MAX_BYTES {
            return Err(invalid("Dimensione non valida"));
        }
        let path = self.path_for(key)?;
        if !fs::symlink_metadata(&path)?.file_type().is_file() {
            return Err(invalid("Il file storage non è un file regolare"));
        }
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() != expected_size {
            return Err(invalid("Dimensione storage diversa dai metadati"));
        }
        let mut data = Vec::new();
        file.take(expected_size + 1).read_to_end(&mut data)?;
        if data.len() as u64 != expected_size {
            return Err(invalid("Dimensione storage diversa dai metadati"));
        }
        Ok(data)
    }
}

/// Tests use exclusively disposable directories, without touching .env or
/// the development database or real storage.
#[cfg(test)]
pub(crate) struct TestDirectory(pub PathBuf);

#[cfg(test)]
impl TestDirectory {
    pub(crate) fn new() -> Self {
        let path = std::env::temp_dir().join(format!("dawiki-media-test-{}", random_key().unwrap()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    pub(crate) fn storage(&self, limit: u64) -> MediaStorage {
        let static_root = self.0.join("static");
        fs::create_dir_all(&static_root).unwrap();
        MediaStorage::open(&self.0.join("media"), &static_root, limit).unwrap()
    }
}

#[cfg(test)]
impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_names_and_keys_are_not_paths() {
        for name in ["settings.png", "screen-2.JPG", "my_file.webp", "a.b.gif"] {
            assert!(media_type(name).is_some(), "{name}");
        }
        for name in ["", ".", "..", ".hidden.png", "../a.png", "a/b.png", "a\\b.png",
                     "a.svg", "a.html", "a.png.exe", "a%2fb.png", "a b.png", "a\0.png"] {
            assert!(media_type(name).is_none(), "{name}");
        }
        assert!(media_type(&format!("{}.png", "a".repeat(252))).is_none());
        assert!(valid_storage_key(&"a1".repeat(32)));
        for key in ["../secret", "", &"A".repeat(64), &"a".repeat(63), &"z".repeat(64)] {
            assert!(!valid_storage_key(key));
        }
    }

    #[test]
    fn private_unique_files_and_bounded_reads() {
        let temporary = TestDirectory::new();
        let storage = temporary.storage(4);
        let first = storage.store(b"abcd").unwrap();
        let second = storage.store(b"abcd").unwrap();
        assert_ne!(first, second);
        assert!(valid_storage_key(&first));
        assert_eq!(storage.read(&first, 4).unwrap().as_slice(), b"abcd");
        assert_eq!(storage.read(&second, 4).unwrap().as_slice(), b"abcd");
        assert!(storage.store(b"").is_err());
        assert!(storage.store(b"abcde").is_err());
        assert!(storage.read(&first, 3).is_err());
        assert!(storage.read(&first, 0).is_err());
        assert!(storage.read(&first, -1).is_err());
        assert!(storage.read(&first, HARD_MAX_BYTES as i64 + 1).is_err());
        assert!(storage.read("../secret", 4).is_err());
        assert!(storage.read(&"f".repeat(64), 4).is_err());
        assert_eq!(fs::read_dir(&storage.root).unwrap().count(), 2);

        // A lower upload limit does not affect the readability of old files.
        let lower = temporary.storage(1);
        assert!(lower.store(b"abcd").is_err());
        assert_eq!(lower.read(&first, 4).unwrap().as_slice(), b"abcd");
    }

    #[test]
    fn configuration_refuses_the_public_directory_and_invalid_limits() {
        let temporary = TestDirectory::new();
        let static_root = temporary.0.join("static");
        fs::create_dir(&static_root).unwrap();
        assert!(MediaStorage::open(&static_root, &static_root, 1).is_err());
        assert!(MediaStorage::open(&static_root.join("nested"), &static_root, 1).is_err());
        assert!(!static_root.join("nested").exists());
        assert!(MediaStorage::open(&temporary.0, &static_root, 1).is_err());
        for limit in [0, HARD_MAX_BYTES + 1] {
            assert!(MediaStorage::open(&temporary.0.join("private"), &static_root, limit).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_files_and_public_directory_aliases() {
        use std::os::unix::fs::symlink;
        let temporary = TestDirectory::new();
        let storage = temporary.storage(10);
        let outside = temporary.0.join("outside");
        fs::write(&outside, b"secret").unwrap();
        let key = "a".repeat(64);
        symlink(&outside, storage.path_for(&key).unwrap()).unwrap();
        assert!(storage.read(&key, 6).is_err());
        let alias = temporary.0.join("alias");
        let static_root = temporary.0.join("static");
        symlink(&static_root, &alias).unwrap();
        assert!(MediaStorage::open(&alias, &static_root, 1).is_err());
    }
}
