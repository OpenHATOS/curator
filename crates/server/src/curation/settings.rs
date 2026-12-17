//! Stored rule settings: one row per rule in `policy_rules`.

use anyhow::{Context, Result, bail, ensure};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use sqlx::PgPool;

use super::{ImmatureParams, Mode, RuleConfig, RuleId, StaleParams, VulnerableParams};

/// Load the stored settings of every rule, ordered by rule name.
///
/// # Errors
///
/// Returns an error if the query fails or a row holds an unknown rule or mode.
pub async fn load_all(pool: &PgPool) -> Result<Vec<RuleConfig>> {
    let rows: Vec<(String, bool, String, serde_json::Value)> =
        sqlx::query_as("SELECT rule, enabled, mode, params FROM policy_rules ORDER BY rule")
            .fetch_all(pool)
            .await?;
    rows.into_iter()
        .map(|(rule_name, enabled, mode_name, params)| {
            let Some(rule) = RuleId::parse(&rule_name) else {
                bail!("unknown policy rule {rule_name:?} in policy_rules");
            };
            let Some(mode) = Mode::parse(&mode_name) else {
                bail!("unknown mode {mode_name:?} for policy rule {rule_name:?}");
            };
            Ok(RuleConfig {
                rule,
                enabled,
                mode,
                params,
            })
        })
        .collect()
}

/// Checks that a rule's parameters decode as its typed parameters and that
/// their values are in range. `null` and `{}` mean the defaults. Malformed
/// parameters are an error, so a bad row cannot quietly weaken enforcement.
///
/// # Errors
///
/// Returns an error naming the rule when the parameters do not decode, carry
/// an unknown key, or hold an out-of-range value.
pub fn validate_params(rule: RuleId, params: &Value) -> Result<()> {
    let empty = Value::Object(Map::new());
    let params = if params.is_null() { &empty } else { params };
    let checked = match rule {
        RuleId::Vulnerable => decode_checked::<VulnerableParams>(params, |_| Ok(())),
        RuleId::Stale => decode_checked::<StaleParams>(params, |stale| {
            ensure!(
                stale.max_age_months >= 0,
                "max_age_months must not be negative"
            );
            Ok(())
        }),
        RuleId::Immature => decode_checked::<ImmatureParams>(params, |immature| {
            ensure!(
                immature.min_age_days >= 0,
                "min_age_days must not be negative"
            );
            if let Some(min) = immature.relax_min_cvss {
                ensure!(
                    (0.0..=10.0).contains(&min),
                    "relax_min_cvss must be between 0 and 10"
                );
            }
            Ok(())
        }),
        RuleId::Unmaintained | RuleId::SingleVersion => match params.as_object() {
            Some(object) if object.is_empty() => Ok(()),
            _ => bail!("takes no parameters"),
        },
    };
    checked.with_context(|| format!("policy rule {} has invalid parameters", rule.as_str()))
}

/// Decodes `params` as `T`, then runs `check` on the decoded value.
fn decode_checked<T: DeserializeOwned>(
    params: &Value,
    check: impl FnOnce(&T) -> Result<()>,
) -> Result<()> {
    let typed: T = serde_json::from_value(params.clone())?;
    check(&typed)
}

/// Save one rule's settings, replacing the stored row for that rule.
///
/// # Errors
///
/// Returns an error if the upsert fails.
pub async fn save(pool: &PgPool, cfg: &RuleConfig) -> Result<()> {
    sqlx::query(
        "INSERT INTO policy_rules (rule, enabled, mode, params) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (rule) DO UPDATE SET \
             enabled = EXCLUDED.enabled, mode = EXCLUDED.mode, params = EXCLUDED.params",
    )
    .bind(cfg.rule.as_str())
    .bind(cfg.enabled)
    .bind(cfg.mode.as_str())
    .bind(&cfg.params)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn null_and_empty_params_mean_the_defaults() {
        assert!(validate_params(RuleId::Immature, &Value::Null).is_ok());
        assert!(validate_params(RuleId::Immature, &json!({})).is_ok());
        assert!(validate_params(RuleId::Unmaintained, &json!({})).is_ok());
    }

    #[test]
    fn unknown_key_is_rejected_rather_than_defaulted() {
        let typo = json!({ "min_age_day": 0 });
        assert!(validate_params(RuleId::Immature, &typo).is_err());
    }

    #[test]
    fn negative_or_out_of_range_values_are_rejected() {
        assert!(validate_params(RuleId::Immature, &json!({ "min_age_days": -1 })).is_err());
        assert!(validate_params(RuleId::Stale, &json!({ "max_age_months": -3 })).is_err());
        assert!(validate_params(RuleId::Immature, &json!({ "relax_min_cvss": 11.0 })).is_err());
        assert!(validate_params(RuleId::Immature, &json!({ "relax_min_cvss": 7.5 })).is_ok());
    }

    #[test]
    fn rules_without_parameters_reject_any_keys() {
        assert!(validate_params(RuleId::SingleVersion, &json!({ "x": 1 })).is_err());
    }

    #[test]
    fn seeded_parameters_are_valid() {
        assert!(validate_params(RuleId::Vulnerable, &json!({ "include_unsound": false })).is_ok());
        assert!(validate_params(RuleId::Stale, &json!({ "max_age_months": 18 })).is_ok());
        assert!(
            validate_params(
                RuleId::Immature,
                &json!({ "min_age_days": 2, "relax_cve": true, "relax_min_cvss": null })
            )
            .is_ok()
        );
    }
}
