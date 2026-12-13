//! Token-Speicher: Secret Service oder Datei mit 0600.

use std::future::Future;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    Locked,
    Unavailable,
    Io(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreKind {
    SecretService,
    File,
}

pub trait TokenStore: Send + Sync {
    fn get(&self) -> Result<Option<String>, StoreError>;
    fn set(&self, t: &str) -> Result<(), StoreError>;
    fn clear(&self) -> Result<(), StoreError>;
    /// Ob `set` voraussichtlich klappt (etwa: Schlüsselbund entsperrt). Fragt nichts ab, was
    /// einen Entsperr-Dialog öffnet.
    fn writable(&self) -> Result<(), StoreError> {
        self.get().map(|_| ())
    }
}

pub struct FileStore {
    path: PathBuf,
}

impl FileStore {
    pub fn new(config_dir: &Path) -> Self {
        Self {
            path: config_dir.join("token"),
        }
    }
}

impl TokenStore for FileStore {
    fn get(&self) -> Result<Option<String>, StoreError> {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = std::fs::metadata(&self.path)
            && meta.mode() & 0o077 != 0
        {
            tracing::warn!(
                "Token-Datei {} war zu offen, setze Rechte auf 0600",
                self.path.display()
            );
            std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600))
                .map_err(io_err)?;
        }
        match std::fs::read_to_string(&self.path) {
            Ok(s) => {
                let t = s.trim();
                Ok((!t.is_empty()).then(|| t.to_string()))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_err(e)),
        }
    }

    fn set(&self, t: &str) -> Result<(), StoreError> {
        let dir = self.path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir).map_err(io_err)?;
        // Erst in eine 0600-Datei schreiben, dann ersetzen: das Token liegt nie offen auf der Platte.
        let tmp = self.path.with_extension("tmp");
        let _ = std::fs::remove_file(&tmp); // Rest eines abgebrochenen Schreibvorgangs
        let result = self.write_tmp_and_rename(&tmp, t);
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }

    fn clear(&self) -> Result<(), StoreError> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_err(e)),
        }
    }
}

impl FileStore {
    fn write_tmp_and_rename(&self, tmp: &Path, t: &str) -> Result<(), StoreError> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(tmp)
            .map_err(io_err)?;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(io_err)?;
        f.write_all(t.as_bytes()).map_err(io_err)?;
        f.sync_all().map_err(io_err)?;
        std::fs::rename(tmp, &self.path).map_err(io_err)
    }
}

fn io_err(e: std::io::Error) -> StoreError {
    StoreError::Io(e.to_string())
}

/// Text für den Tray, wenn der Speicher Probleme macht; `None`, wenn alles in Ordnung ist.
#[cfg(test)]
pub fn store_status_text(store: &dyn TokenStore) -> Option<String> {
    store.get().err().map(|e| store_error_text(&e))
}

/// Text für den Tray zu einem Fehler des Token-Speichers.
pub fn store_error_text(e: &StoreError) -> String {
    match e {
        StoreError::Locked => "Schlüsselbund gesperrt".into(),
        StoreError::Unavailable => "Schlüsselbund nicht erreichbar".into(),
        StoreError::Io(e) => format!("Token-Speicher: {e}"),
    }
}

/// Token im Secret Service (KWallet, GNOME Keyring), Attribute `application` und `server`.
pub struct SecretServiceStore {
    server_url: String,
}

impl SecretServiceStore {
    pub fn new(server_url: &str) -> Self {
        Self {
            server_url: server_url.to_string(),
        }
    }

    fn attributes(&self) -> [(&'static str, String); 2] {
        [
            ("application", "claude-call".to_string()),
            ("server", self.server_url.clone()),
        ]
    }

    async fn collection() -> Result<oo7::dbus::Collection, StoreError> {
        let service = oo7::dbus::Service::new().await.map_err(map_oo7_error)?;
        let collection = service.default_collection().await.map_err(map_oo7_error)?;
        if collection.is_locked().await.map_err(map_oo7_error)? {
            return Err(StoreError::Locked);
        }
        Ok(collection)
    }
}

/// Alle Methoden blockieren (D-Bus-Rundreise): aus Async-Code nur über `spawn_blocking` aufrufen.
impl TokenStore for SecretServiceStore {
    fn get(&self) -> Result<Option<String>, StoreError> {
        let attrs = self.attributes();
        block_on(async move {
            let collection = Self::collection().await?;
            let items = collection
                .search_items(&attrs)
                .await
                .map_err(map_oo7_error)?;
            let Some(item) = items.first() else {
                return Ok(None);
            };
            let secret = item.secret().await.map_err(map_oo7_error)?;
            String::from_utf8(secret.as_bytes().to_vec())
                .map(Some)
                .map_err(|_| StoreError::Io("Token ist kein UTF-8".into()))
        })
    }

    fn set(&self, t: &str) -> Result<(), StoreError> {
        let attrs = self.attributes();
        let token = t.to_string();
        block_on(async move {
            let collection = Self::collection().await?;
            collection
                .create_item("Claude Call", &attrs, token, true, None)
                .await
                .map_err(map_oo7_error)?;
            Ok(())
        })
    }

    fn clear(&self) -> Result<(), StoreError> {
        let attrs = self.attributes();
        block_on(async move {
            let collection = Self::collection().await?;
            for item in collection
                .search_items(&attrs)
                .await
                .map_err(map_oo7_error)?
            {
                item.delete(None).await.map_err(map_oo7_error)?;
            }
            Ok(())
        })
    }
}

pub(crate) fn map_oo7_error(e: oo7::dbus::Error) -> StoreError {
    use oo7::dbus::{Error, ServiceError};
    match e {
        Error::Service(ServiceError::IsLocked(_)) | Error::Dismissed => StoreError::Locked,
        Error::ZBus(_) | Error::Service(ServiceError::ZBus(_)) => StoreError::Unavailable,
        other => StoreError::Io(other.to_string()),
    }
}

/// Führt ein Future auf einem eigenen Thread mit eigener Laufzeit aus. Funktioniert damit auch
/// aus einem Tokio-Worker heraus, ohne dass `block_on` dort in Panik gerät.
fn block_on<T: Send>(
    fut: impl Future<Output = Result<T, StoreError>> + Send,
) -> Result<T, StoreError> {
    std::thread::scope(|s| {
        s.spawn(|| {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(io_err)?;
            rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(30), fut)
                    .await
                    .unwrap_or(Err(StoreError::Unavailable))
            })
        })
        .join()
        .unwrap_or_else(|_| Err(StoreError::Io("Schlüsselbund-Thread abgestürzt".into())))
    })
}

fn probe_secret_service() -> Result<(), StoreError> {
    block_on(async {
        oo7::dbus::Service::new()
            .await
            .map(|_| ())
            .map_err(map_oo7_error)
    })
}

/// `true`, wenn der Secret Service auf dem Session-Bus antwortet. Blockiert.
pub fn secret_service_available() -> bool {
    match probe_secret_service() {
        Ok(()) => true,
        Err(e) => {
            tracing::debug!("Secret Service antwortet nicht: {e:?}");
            false
        }
    }
}

/// Nimmt den Secret Service, wenn er erreichbar ist, sonst die Token-Datei (mit Warnung im Log).
pub fn open_store(config_dir: &Path, server_url: &str) -> (Box<dyn TokenStore>, StoreKind) {
    match probe_secret_service() {
        Ok(()) => (
            Box::new(SecretServiceStore::new(server_url)),
            StoreKind::SecretService,
        ),
        Err(e) => {
            tracing::warn!(
                "Secret Service nicht erreichbar ({e:?}); das Token liegt in {}/token mit Rechten 0600",
                config_dir.display()
            );
            (Box::new(FileStore::new(config_dir)), StoreKind::File)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oo7_errors_map_to_store_errors() {
        use oo7::dbus::{Error, ServiceError};
        assert_eq!(
            map_oo7_error(Error::Service(ServiceError::IsLocked("x".into()))),
            StoreError::Locked
        );
        assert_eq!(map_oo7_error(Error::Dismissed), StoreError::Locked);
        assert_eq!(
            map_oo7_error(Error::ZBus(zbus::Error::NameTaken)),
            StoreError::Unavailable
        );
        assert!(matches!(map_oo7_error(Error::Deleted), StoreError::Io(_)));
    }

    #[test]
    fn file_store_has_0600() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path());
        store.set("geheim").unwrap();
        let mode = std::fs::metadata(dir.path().join("token"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        // Auch beim Überschreiben einer zu offenen Datei.
        std::fs::set_permissions(
            dir.path().join("token"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        store.set("neu").unwrap();
        let mode = std::fs::metadata(dir.path().join("token"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn file_store_get_tightens_loose_mode_and_set_clears_stale_tmp() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path());
        std::fs::write(dir.path().join("token"), "abc\n").unwrap();
        std::fs::set_permissions(
            dir.path().join("token"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert_eq!(store.get(), Ok(Some("abc".into())));
        let mode = std::fs::metadata(dir.path().join("token"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::write(dir.path().join("token.tmp"), "alt").unwrap();
        store.set("neu").unwrap();
        assert!(!dir.path().join("token.tmp").exists());
        assert_eq!(store.get(), Ok(Some("neu".into())));
    }

    #[test]
    fn file_store_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(&dir.path().join("neu"));
        assert_eq!(store.get(), Ok(None));
        store.set("abc").unwrap();
        assert_eq!(store.get(), Ok(Some("abc".into())));
        store.clear().unwrap();
        assert_eq!(store.get(), Ok(None));
        store.clear().unwrap();
    }

    struct Fake(StoreError);
    impl TokenStore for Fake {
        fn get(&self) -> Result<Option<String>, StoreError> {
            Err(self.0.clone())
        }
        fn set(&self, _: &str) -> Result<(), StoreError> {
            Err(self.0.clone())
        }
        fn clear(&self) -> Result<(), StoreError> {
            Err(self.0.clone())
        }
    }

    #[test]
    fn locked_keyring_status() {
        assert_eq!(
            store_status_text(&Fake(StoreError::Locked)).as_deref(),
            Some("Schlüsselbund gesperrt")
        );
        assert!(store_status_text(&Fake(StoreError::Io("x".into()))).is_some());
    }

    /// Rauchtest gegen den echten Secret Service: `cargo test -- --ignored secret_service_smoke`.
    /// Nimmt einen Wegwerf-Eintrag und löscht ihn wieder.
    #[test]
    #[ignore = "braucht einen laufenden, entsperrten Secret Service"]
    fn secret_service_smoke() {
        let store = SecretServiceStore::new("https://wegwerf.invalid/claude-call-smoke");
        let result = (|| {
            assert_eq!(store.get()?, None);
            store.set("smoke-token")?;
            assert_eq!(store.get()?, Some("smoke-token".into()));
            store.set("smoke-token-2")?;
            assert_eq!(store.get()?, Some("smoke-token-2".into()));
            Ok::<_, StoreError>(())
        })();
        let cleanup = store.clear();
        assert_eq!(store.get(), Ok(None));
        result.unwrap();
        cleanup.unwrap();
    }
}
