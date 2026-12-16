//! The header every statistics document carries, whatever the engine.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Format marker written into every export. Bumped only on a breaking change
/// to the document, so an older binary refuses a newer file rather than
/// silently misreading it.
pub const FORMAT: &str = "phantomrows/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Postgres,
    Mysql,
    Mariadb,
}

impl Engine {
    /// Infer the engine from a connection URL.
    pub fn from_url(url: &str) -> Option<Self> {
        let scheme = url.split("://").next()?.to_ascii_lowercase();
        match scheme.as_str() {
            "postgres" | "postgresql" => Some(Self::Postgres),
            "mysql" => Some(Self::Mysql),
            "mariadb" => Some(Self::Mariadb),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::Mysql => "mysql",
            Self::Mariadb => "mariadb",
        }
    }

    /// MySQL and MariaDB speak the same wire protocol and the same statistics
    /// tables; only MariaDB adds the engine-independent ones.
    pub fn is_mysql_family(&self) -> bool {
        matches!(self, Self::Mysql | Self::Mariadb)
    }
}

impl fmt::Display for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Envelope {
    pub format: String,
    pub engine: Engine,
    pub server_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_version_num: Option<u32>,
    pub exported_at: String,
    pub database: String,
    #[serde(default)]
    pub tool_version: String,
}

impl Envelope {
    pub fn new(engine: Engine, server_version: String, database: String) -> Self {
        Self {
            format: FORMAT.to_string(),
            engine,
            server_version,
            server_version_num: None,
            exported_at: now_rfc3339(),
            database,
            tool_version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }

    pub fn validate(&self, target: Engine) -> crate::Result<()> {
        if self.format != FORMAT {
            return Err(crate::Error::Format {
                found: self.format.clone(),
                expected: FORMAT,
            });
        }
        // MySQL statistics restore into MariaDB and back for the InnoDB
        // tables, so the family is the unit of compatibility, not the engine.
        let compatible =
            self.engine == target || (self.engine.is_mysql_family() && target.is_mysql_family());
        if !compatible {
            return Err(crate::Error::EngineMismatch {
                exported: self.engine,
                target,
            });
        }
        Ok(())
    }
}

/// Timestamps without pulling in a date library: the only consumer is a human
/// reading the file and a diff deciding whether statistics are stale.
fn now_rfc3339() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = secs / 86_400;
    let time_of_day = secs % 86_400;
    let (y, m, d) = civil_from_days(days as i64);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        time_of_day / 3600,
        (time_of_day % 3600) / 60,
        time_of_day % 60
    )
}

/// Howard Hinnant's days-from-civil, inverted. Public-domain algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_from_url() {
        assert_eq!(Engine::from_url("postgres://h/db"), Some(Engine::Postgres));
        assert_eq!(
            Engine::from_url("postgresql://h/db"),
            Some(Engine::Postgres)
        );
        assert_eq!(Engine::from_url("mysql://h/db"), Some(Engine::Mysql));
        assert_eq!(Engine::from_url("mariadb://h/db"), Some(Engine::Mariadb));
        assert_eq!(Engine::from_url("sqlite://x"), None);
    }

    #[test]
    fn mysql_statistics_load_into_mariadb() {
        let env = Envelope::new(Engine::Mysql, "8.4.0".into(), "shop".into());
        assert!(env.validate(Engine::Mariadb).is_ok());
        assert!(env.validate(Engine::Postgres).is_err());
    }

    #[test]
    fn a_future_format_is_refused_not_guessed_at() {
        let mut env = Envelope::new(Engine::Postgres, "18".into(), "shop".into());
        env.format = "phantomrows/v2".into();
        assert!(matches!(
            env.validate(Engine::Postgres),
            Err(crate::Error::Format { .. })
        ));
    }

    #[test]
    fn timestamp_is_a_plausible_rfc3339() {
        let s = now_rfc3339();
        assert_eq!(s.len(), 20, "{s}");
        assert!(s.ends_with('Z'));
        assert!(s[0..4].parse::<u32>().unwrap() >= 2026);
    }
}
