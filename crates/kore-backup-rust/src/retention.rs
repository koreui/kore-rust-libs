//! Cuanto más antigua es una copia, menos se conservan: todas las de los primeros días, después una
//! por día, por semana, por mes y por año.

use std::collections::BTreeSet;

use laravel::time::tz::TimeZone;
use laravel::time::{Span, Timestamp};

use crate::config::BackupConfig;
use crate::store::{Kind, StoredBackup};

const MEGABYTE: u64 = 1024 * 1024;

/// Las que sobran. `backups` va de la más reciente a la más antigua.
///
/// Cada tipo se reparte por su cuenta, y las parciales sólo ocupan el espacio que dejan las
/// completas: una parcial nunca hace borrar una completa. La completa más reciente no se borra nunca,
/// y las `keep_minimum` primeras no se borran por tamaño.
pub fn expired(backups: &[StoredBackup], now: Timestamp, config: &BackupConfig) -> laravel::Result<Vec<StoredBackup>> {
    let max_bytes = config.max_megabytes.saturating_mul(MEGABYTE);
    let mut kept_bytes: u64 = 0;
    let mut expired = Vec::new();

    for kind in [Kind::Full, Kind::Database, Kind::Files] {
        let mut calendar = Calendar::new(now, config)?;
        let mut protected = if kind == Kind::Full {
            config.keep_minimum.max(1)
        } else {
            0
        };

        for (index, backup) in backups.iter().filter(|backup| backup.kind == kind).enumerate() {
            let newest = kind == Kind::Full && index == 0;
            let wanted = calendar.keeps(backup.made_at) || newest;
            let fits = protected > 0 || kept_bytes.saturating_add(backup.size) <= max_bytes;

            if wanted && fits {
                kept_bytes = kept_bytes.saturating_add(backup.size);
                protected = protected.saturating_sub(1);
            } else {
                expired.push(backup.clone());
            }
        }
    }

    Ok(expired)
}

/// Los megabytes que ocupan si pasan del máximo.
pub fn oversize<'a>(backups: impl Iterator<Item = &'a StoredBackup>, config: &BackupConfig) -> Option<u64> {
    let bytes: u64 = backups.map(|backup| backup.size).sum();

    (bytes > config.max_megabytes.saturating_mul(MEGABYTE)).then(|| bytes.div_ceil(MEGABYTE))
}

struct Calendar {
    daily: Timestamp,
    weekly: Timestamp,
    monthly: Timestamp,
    yearly: Timestamp,
    end: Timestamp,
    seen: BTreeSet<String>,
}

impl Calendar {
    fn new(now: Timestamp, config: &BackupConfig) -> laravel::Result<Self> {
        let daily = now
            .to_zoned_datetime(TimeZone::UTC)
            .checked_sub(Span::new().try_days(config.keep_all_days)?)?;
        let weekly = daily.checked_sub(Span::new().try_days(config.keep_daily_days)?)?;
        let monthly = weekly.checked_sub(Span::new().try_weeks(config.keep_weekly_weeks)?)?;
        let yearly = monthly.checked_sub(Span::new().try_months(config.keep_monthly_months)?)?;
        let end = yearly.checked_sub(Span::new().try_years(config.keep_yearly_years)?)?;

        Ok(Self {
            daily: daily.timestamp(),
            weekly: weekly.timestamp(),
            monthly: monthly.timestamp(),
            yearly: yearly.timestamp(),
            end: end.timestamp(),
            seen: BTreeSet::new(),
        })
    }

    /// Si es la primera de su periodo. Hay que preguntar de la más reciente a la más antigua.
    fn keeps(&mut self, made_at: Timestamp) -> bool {
        let format = if made_at > self.daily {
            return true;
        } else if made_at <= self.end {
            return false;
        } else if made_at > self.weekly {
            "%Y-%m-%d"
        } else if made_at > self.monthly {
            "%G-W%V"
        } else if made_at > self.yearly {
            "%Y-%m"
        } else {
            "%Y"
        };

        self.seen.insert(made_at.strftime(format).to_string())
    }
}

#[cfg(test)]
mod tests {
    use laravel::time::ToSpan;

    use super::*;

    const NOW: Timestamp = Timestamp::constant(1_800_000_000, 0);

    fn config(max_megabytes: u64) -> BackupConfig {
        BackupConfig {
            enabled: true,
            name: None,
            disks: Vec::new(),
            sources: Vec::new(),
            archive_password: None,
            notification_mail: None,
            max_age_days: 1,
            max_megabytes,
            keep_minimum: 3,
            keep_all_days: 7,
            keep_daily_days: 16,
            keep_weekly_weeks: 8,
            keep_monthly_months: 4,
            keep_yearly_years: 2,
            pg_dump_binary: String::new(),
            dump_timeout_minutes: 1,
        }
    }

    /// Una por día, de `megabytes` cada una. La ruta es su edad en días.
    fn daily(days: i64, kind: Kind, megabytes: u64) -> Vec<StoredBackup> {
        (0..days)
            .map(|day| StoredBackup {
                path: day.to_string(),
                made_at: NOW - (day * 24).hours(),
                kind,
                size: megabytes * MEGABYTE,
            })
            .collect()
    }

    fn kept(backups: &[StoredBackup], config: &BackupConfig) -> Vec<i64> {
        let expired = expired(backups, NOW, config).unwrap();

        backups
            .iter()
            .filter(|backup| !expired.contains(backup))
            .map(|backup| backup.path.parse().unwrap())
            .collect()
    }

    #[test]
    fn older_backups_are_thinned_out() {
        let kept = kept(&daily(1500, Kind::Full, 0), &config(1));
        let between = |from: i64, to: i64| kept.iter().filter(|day| (from..to).contains(*day)).count();

        assert_eq!(between(0, 23), 23);
        assert!((8..=9).contains(&between(23, 79)), "{}", between(23, 79));
        assert!((4..=5).contains(&between(79, 201)), "{}", between(79, 201));
        assert!((2..=3).contains(&between(201, 932)), "{}", between(201, 932));
        assert_eq!(between(932, 1500), 0);
    }

    #[test]
    fn the_periods_are_configurable() {
        let config = BackupConfig {
            keep_all_days: 2,
            keep_daily_days: 0,
            keep_weekly_weeks: 0,
            keep_monthly_months: 0,
            keep_yearly_years: 0,
            ..config(1)
        };

        assert_eq!(kept(&daily(10, Kind::Full, 0), &config), [0, 1]);
    }

    #[test]
    fn the_oldest_go_first_when_they_do_not_fit() {
        assert_eq!(kept(&daily(6, Kind::Full, 10), &config(40)), [0, 1, 2, 3]);
    }

    #[test]
    fn a_backup_over_the_limit_does_not_remove_all_the_others() {
        assert_eq!(kept(&daily(6, Kind::Full, 100), &config(40)), [0, 1, 2]);
    }

    #[test]
    fn the_newest_always_stays() {
        let ancient = [StoredBackup {
            path: "0".into(),
            made_at: Timestamp::constant(1_000_000_000, 0),
            kind: Kind::Full,
            size: 10,
        }];

        assert_eq!(kept(&ancient, &config(0)), [0]);
    }

    #[test]
    fn a_partial_backup_never_removes_a_full_one() {
        let mut backups = daily(4, Kind::Full, 10);
        // Más recientes que las completas y del mismo día que ellas.
        let partial = daily(4, Kind::Database, 10).into_iter().map(|backup| StoredBackup {
            path: format!("10{}", backup.path),
            made_at: backup.made_at + 1.minute(),
            ..backup
        });
        backups.extend(partial);
        backups.sort_by_key(|backup| std::cmp::Reverse(backup.made_at));

        assert_eq!(kept(&backups, &config(50)), [100, 0, 1, 2, 3]);
    }

    #[test]
    fn a_full_backup_is_kept_even_if_a_partial_one_is_newer_in_its_period() {
        let at = |path: &str, hours: i64, kind| StoredBackup {
            path: path.into(),
            made_at: NOW - (10 * 24 + hours).hours(),
            kind,
            size: 0,
        };
        let backups = [
            at("0", -240, Kind::Full),
            at("1", 1, Kind::Database),
            at("2", 2, Kind::Full),
        ];

        assert_eq!(kept(&backups, &config(1)), [0, 1, 2]);
    }
}
