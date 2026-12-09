use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const DEFAULT_BACKEND: &str = "http://127.0.0.1:7360";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BootstrapConfig {
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_dir: Option<PathBuf>,
}

pub fn native_config_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ri-desktop")
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub fn default_data_dir() -> Result<PathBuf> {
    Ok(dirs::data_dir()
        .context("cannot locate user data directory")?
        .join("ri"))
}

fn data_dir_from_args<I: IntoIterator<Item = String>>(args: I) -> Option<String> {
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if let Some(value) = arg.strip_prefix("--data-dir=") {
            return non_empty(value);
        }
        if arg == "--data-dir" {
            return args.next().and_then(|value| non_empty(&value));
        }
    }
    None
}

pub fn resolved_data_dir(cfg: &BootstrapConfig) -> Result<PathBuf> {
    let Some(configured) = cfg.data_dir.as_ref() else {
        return default_data_dir();
    };
    anyhow::ensure!(
        configured.is_absolute(),
        "the data folder must be an absolute path: {}",
        configured.display()
    );
    Ok(configured.clone())
}

fn backend_from_args<I: IntoIterator<Item = String>>(args: I) -> Option<String> {
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if let Some(value) = arg.strip_prefix("--backend=") {
            return non_empty(value);
        }
        if arg == "--backend" {
            return args.next().and_then(|value| non_empty(&value));
        }
    }
    None
}

pub fn connection_path() -> Result<PathBuf> {
    Ok(native_config_dir().join("desktop.db"))
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("desktop runtime")
        .block_on(future)
}

async fn open(path: &Path) -> Result<sqlx::SqlitePool> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true);
    let pool = sqlx::SqlitePool::connect_with(options)
        .await
        .with_context(|| format!("open {}", path.display()))?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS endpoint (
             id       INTEGER PRIMARY KEY CHECK (id = 1),
             backend  TEXT NOT NULL,
             data_dir TEXT NOT NULL DEFAULT ''
         )",
    )
    .execute(&pool)
    .await?;
    Ok(pool)
}

pub async fn load_saved_connection(path: &Path) -> Result<BootstrapConfig> {
    let pool = open(path).await?;
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT backend, data_dir FROM endpoint WHERE id = 1")
            .fetch_optional(&pool)
            .await?;
    pool.close().await;
    let Some((backend, data_dir)) = row else {
        return Ok(BootstrapConfig::default());
    };
    Ok(BootstrapConfig {
        backend: non_empty(&backend)
            .map(|value| validate_backend(&value))
            .transpose()?,
        data_dir: non_empty(&data_dir).map(PathBuf::from),
    })
}

pub async fn save_connection_at(path: &Path, config: &BootstrapConfig) -> Result<()> {
    let backend = validate_backend(&resolved_backend(config))?;
    let data_dir = match config.data_dir.clone() {
        Some(dir) => {
            anyhow::ensure!(
                dir.is_absolute(),
                "the data folder must be an absolute path: {}",
                dir.display()
            );
            dir.to_string_lossy().into_owned()
        }
        None => String::new(),
    };
    let pool = open(path).await?;
    sqlx::query("INSERT OR REPLACE INTO endpoint (id, backend, data_dir) VALUES (1, ?, ?)")
        .bind(&backend)
        .bind(&data_dir)
        .execute(&pool)
        .await?;
    pool.close().await;
    Ok(())
}

pub fn save_connection(config: &BootstrapConfig) -> Result<()> {
    block_on(save_connection_at(&connection_path()?, config))
}

pub fn load_bootstrap() -> Result<BootstrapConfig> {
    let saved = block_on(load_saved_connection(&connection_path()?))?;
    let backend = backend_from_args(std::env::args().skip(1))
        .or_else(|| {
            std::env::var("RI_BACKEND")
                .ok()
                .as_deref()
                .and_then(non_empty)
        })
        .or(saved.backend)
        .unwrap_or_else(|| DEFAULT_BACKEND.into());
    let data_dir = data_dir_from_args(std::env::args().skip(1))
        .or_else(|| {
            std::env::var("RI_DATA_DIR")
                .ok()
                .as_deref()
                .and_then(non_empty)
        })
        .map(PathBuf::from)
        .or(saved.data_dir);
    let config = BootstrapConfig {
        backend: Some(validate_backend(&backend)?),
        data_dir,
    };
    resolved_data_dir(&config)?;
    Ok(config)
}

pub fn validate_backend(value: &str) -> Result<String> {
    let url =
        url::Url::parse(value.trim()).context("enter a complete http:// or https:// server URL")?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https") && url.host_str().is_some(),
        "server URL must use http:// or https://"
    );
    anyhow::ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "enter credentials in the auth token field, and omit URL queries and fragments"
    );
    Ok(url.as_str().trim_end_matches('/').to_string())
}

pub fn resolved_backend(cfg: &BootstrapConfig) -> String {
    cfg.backend
        .as_deref()
        .and_then(non_empty)
        .unwrap_or_else(|| DEFAULT_BACKEND.to_string())
        .trim_end_matches('/')
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_url_falls_back_to_default() {
        assert_eq!(
            resolved_backend(&BootstrapConfig::default()),
            DEFAULT_BACKEND
        );
        assert_eq!(
            resolved_backend(&BootstrapConfig {
                backend: Some("http://example:7360/".into()),
                ..Default::default()
            }),
            "http://example:7360"
        );
        assert_eq!(
            resolved_backend(&BootstrapConfig {
                backend: Some("   ".into()),
                ..Default::default()
            }),
            DEFAULT_BACKEND
        );
    }

    #[test]
    fn data_directory_defaults_to_user_data_and_rejects_relative_paths() {
        let default = resolved_data_dir(&BootstrapConfig::default()).unwrap();
        assert!(default.is_absolute());
        assert!(default.ends_with("ri"));

        let chosen = BootstrapConfig {
            backend: None,
            data_dir: Some(PathBuf::from("/tmp/ri-data")),
        };
        assert_eq!(
            resolved_data_dir(&chosen).unwrap(),
            PathBuf::from("/tmp/ri-data")
        );

        let relative = BootstrapConfig {
            backend: None,
            data_dir: Some(PathBuf::from("relative/dir")),
        };
        assert!(resolved_data_dir(&relative).is_err());
    }

    #[test]
    fn data_dir_comes_from_launch_arguments() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            data_dir_from_args(args(&["--data-dir", "/tmp/ri-data"])),
            Some("/tmp/ri-data".into())
        );
        assert_eq!(
            data_dir_from_args(args(&["--data-dir=/tmp/ri-data"])),
            Some("/tmp/ri-data".into())
        );
        assert_eq!(data_dir_from_args(args(&["--data-dir", "  "])), None);
        assert_eq!(data_dir_from_args(args(&[])), None);
    }

    #[test]
    fn launch_arguments_supply_the_server_address() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            backend_from_args(args(&["--backend", "http://host:7360"])),
            Some("http://host:7360".into())
        );
        assert_eq!(
            backend_from_args(args(&["--backend=http://host:7360"])),
            Some("http://host:7360".into())
        );
        assert_eq!(backend_from_args(args(&["--backend", "  "])), None);
        assert_eq!(backend_from_args(args(&["--other", "x"])), None);
        assert_eq!(backend_from_args(args(&[])), None);
    }
    #[tokio::test]
    async fn connection_is_a_database_not_a_config_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop.db");
        assert!(
            load_saved_connection(&path)
                .await
                .unwrap()
                .backend
                .is_none()
        );

        let config = BootstrapConfig {
            backend: Some("https://gateway.example/".into()),
            data_dir: Some(PathBuf::from("/tmp/ri-moved")),
        };
        save_connection_at(&path, &config).await.unwrap();

        let saved = load_saved_connection(&path).await.unwrap();
        assert_eq!(resolved_backend(&saved), "https://gateway.example");
        assert_eq!(saved.data_dir, Some(PathBuf::from("/tmp/ri-moved")));

        let header = std::fs::read(&path).unwrap();
        assert_eq!(
            &header[..16],
            b"SQLite format 3\0",
            "the pointer is a database"
        );
        let siblings: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".json"))
            .collect();
        assert!(
            siblings.is_empty(),
            "no json beside the store: {siblings:?}"
        );

        save_connection_at(&path, &config).await.unwrap();
        let pool = open(&path).await.unwrap();
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM endpoint")
            .fetch_one(&pool)
            .await
            .unwrap();
        pool.close().await;
        assert_eq!(rows, 1);

        let relative = BootstrapConfig {
            backend: Some("https://gateway.example/".into()),
            data_dir: Some(PathBuf::from("moved")),
        };
        assert!(save_connection_at(&path, &relative).await.is_err());
        for value in [
            "file:///tmp/server",
            "gateway.example",
            "https://user:secret@host",
            "https://host?token=secret",
        ] {
            assert!(validate_backend(value).is_err(), "{value}");
        }
    }
}
