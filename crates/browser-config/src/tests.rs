use super::*;

#[test]
fn unknown_keys_never_enable_a_feature() {
  let config = FeatureConfig::with_defaults();
  assert!(!config.is_enabled("no.such.feature"));
}

#[test]
fn undeclared_key_cannot_be_set() {
  let mut config = FeatureConfig::with_defaults();
  assert!(!config.set("no.such.feature", true));
  assert!(!config.is_customized());
}

#[test]
fn override_beats_default_and_reset_restores_it() {
  let mut config = FeatureConfig::with_defaults();
  // split is on by default; turning it off is a real customization.
  assert!(config.is_enabled("process.model.split"));
  assert!(config.set("process.model.split", false));
  assert!(!config.is_enabled("process.model.split"));
  assert!(config.is_customized());

  config.reset();
  assert!(config.is_enabled("process.model.split"));
  assert!(!config.is_customized());
}

/// The customization indicator compares against declared defaults: an
/// override that merely restates the default is not a customization.
#[test]
fn an_override_matching_the_default_is_not_customization() {
  let mut config = FeatureConfig::with_defaults();
  // `process.model.split` ships on; recording it on changes nothing.
  assert!(config.set("process.model.split", true));
  assert!(!config.is_customized());
}

#[test]
fn experimental_features_are_off_by_default() {
  let config = FeatureConfig::with_defaults();
  assert!(!config.is_enabled("experimental.web_platform"));
}

/// Exactly topology and confinement wait for the next launch. Pinned
/// against the key constants: if a third key ever joins the set, each
/// consumer has to surface the caveat too, and this test says so.
#[test]
fn only_topology_and_confinement_wait_for_next_launch() {
  let launch_time = [keys::SPLIT_PROCESS, keys::OS_POLICY];
  for feature in FEATURES {
    assert_eq!(
      takes_effect_at_launch(feature.key),
      launch_time.contains(&feature.key),
      "{}",
      feature.key
    );
  }
}

/// Keys must be unique: a duplicate would make `by_key` ambiguous and let
/// the UI show two rows for one setting.
#[test]
fn feature_keys_are_unique() {
  let mut seen: Vec<&str> = Vec::new();
  for feature in FEATURES {
    assert!(!seen.contains(&feature.key), "duplicate feature key: {}", feature.key);
    seen.push(feature.key);
  }
}

/// Every declared default must be reachable through the resolver.
#[test]
fn rows_report_defaults_and_effective_values() {
  let mut config = FeatureConfig::with_defaults();
  let rows = config.rows();
  assert_eq!(rows.len(), FEATURES.len());
  assert!(rows.iter().all(|r| r.is_default));

  config.set("experimental.web_platform", true);
  let rows = config.rows();
  let row = rows
    .iter()
    .find(|r| r.key == "experimental.web_platform")
    .expect("row present");
  assert!(row.enabled);
  assert!(!row.is_default);
}

/// Rows are ordered by tier, then alphabetically by label within a tier.
/// The exact sequence is pinned: it is the settings screen's rendering
/// order, and a new or renamed feature must be placed deliberately.
#[test]
fn rows_are_sorted_by_tier_then_label() {
  let config = FeatureConfig::with_defaults();
  let order: Vec<(RiskTier, &str)> = config.rows().iter().map(|r| (r.tier, r.label)).collect();
  assert_eq!(
    order,
    vec![
      (RiskTier::Caution, "Experimental web platform features"),
      (RiskTier::Caution, "HTTP/3"),
      (RiskTier::Caution, "Zero-copy frame handoff"),
      (RiskTier::Security, "Brokered permissions"),
      (RiskTier::Security, "Browser automation"),
      (RiskTier::Security, "OS-level sandbox"),
      (RiskTier::Security, "Require HTTPS"),
      (RiskTier::Security, "Separate content process"),
      (RiskTier::Security, "Strict content validation"),
    ]
  );
}

#[test]
fn overrides_survive_serialization() {
  let mut config = FeatureConfig::with_defaults();
  config.set("network.http3", false);
  let json = serde_json::to_string(&config).expect("serialize");
  let back: FeatureConfig = serde_json::from_str(&json).expect("deserialize");
  assert!(!back.is_enabled("network.http3"));
}

/// The colour-scheme preference defaults to `System` and round-trips
/// through set/get; `reset` returns it to the default.
#[test]
fn theme_preference_defaults_and_round_trips() {
  let mut config = FeatureConfig::with_defaults();
  assert_eq!(config.theme(), ThemePreference::System);

  config.set_theme(ThemePreference::Light);
  assert_eq!(config.theme(), ThemePreference::Light);

  config.set_theme(ThemePreference::Dark);
  assert_eq!(config.theme(), ThemePreference::Dark);

  // Reset drops the preference back to the shipped default.
  config.reset();
  assert_eq!(config.theme(), ThemePreference::System);
}

/// The theme preference is part of the serialized form. Config-file
/// persistence is still future work (see [`Feature::key`]); this pins
/// the round-trip that feature will rely on.
#[test]
fn theme_survives_serialization() {
  let mut config = FeatureConfig::with_defaults();
  config.set_theme(ThemePreference::Light);
  let json = serde_json::to_string(&config).expect("serialize");
  let back: FeatureConfig = serde_json::from_str(&json).expect("deserialize");
  assert_eq!(back.theme(), ThemePreference::Light);
}

/// Unknown keys are retained rather than dropped, so a config written by a
/// newer build survives an older one reading it.
#[test]
fn unknown_override_keys_are_retained() {
  let json = r#"{"overrides": {"future.feature": true}}"#;
  let config: FeatureConfig = serde_json::from_str(json).expect("deserialize");
  assert_eq!(config.overrides.get("future.feature"), Some(&true));
}

/// Both fields are optional on the wire: an empty config object resolves
/// to shipped defaults.
#[test]
fn an_empty_config_object_deserializes_to_defaults() {
  let config: FeatureConfig = serde_json::from_str("{}").expect("deserialize");
  assert!(config.overrides.is_empty());
  assert_eq!(config.theme(), ThemePreference::System);
}

/// The wire form is the lowercase variant name: these enums serialize as
/// part of user config, so the spelling is a contract, not an implementation
/// detail.
#[test]
fn enum_wire_spellings_are_lowercase() {
  assert_eq!(
    serde_json::to_string(&RiskTier::Security).expect("serialize"),
    "\"security\""
  );
  assert_eq!(
    serde_json::from_str::<RiskTier>("\"caution\"").expect("deserialize"),
    RiskTier::Caution
  );
  assert_eq!(
    serde_json::to_string(&FeatureStatus::Planned).expect("serialize"),
    "\"planned\""
  );
  assert_eq!(
    serde_json::from_str::<FeatureStatus>("\"enforced\"").expect("deserialize"),
    FeatureStatus::Enforced
  );
  assert_eq!(
    serde_json::to_string(&ThemePreference::Light).expect("serialize"),
    "\"light\""
  );
  assert_eq!(
    serde_json::from_str::<ThemePreference>("\"dark\"").expect("deserialize"),
    ThemePreference::Dark
  );
}

/// The `Planned` set must match what is actually on the roadmap. Pinned as
/// a list so shipping enforcement without flipping the feature's `status`
/// (or declaring a new no-op as `Enforced`) fails here instead of leaving
/// the UI and the startup report claiming a capability that is absent.
#[test]
fn planned_features_match_the_key_table() {
  let planned: Vec<&str> = FEATURES
    .iter()
    .filter(|f| f.status == FeatureStatus::Planned)
    .map(|f| f.key)
    .collect();
  assert_eq!(
    planned,
    vec![keys::HTTP3, keys::ZERO_COPY, keys::WEB_PLATFORM],
    "the remaining roadmap items; flip a feature's status as its \
      enforcement lands (split and os_policy flipped with the Servo \
      integration: code reads both keys now)"
  );
}

/// A `Planned` row must still carry its resolved value, so the UI can show
/// "planned" without losing what the user set.
#[test]
fn planned_rows_report_status_and_value() {
  let mut config = FeatureConfig::with_defaults();
  let rows = config.rows();
  let row = rows.iter().find(|r| r.key == keys::ZERO_COPY).expect("row present");
  assert_eq!(row.status, FeatureStatus::Planned);
  assert!(row.enabled);

  config.set(keys::ZERO_COPY, false);
  let rows = config.rows();
  let row = rows.iter().find(|r| r.key == keys::ZERO_COPY).expect("row present");
  assert_eq!(row.status, FeatureStatus::Planned);
  assert!(!row.enabled);
}

/// Every declared feature's key must be reachable through the `keys`
/// module: a key declared in `FEATURES` but missing from `keys` (or
/// vice versa) would let enforcement and the UI drift apart.
#[test]
fn declared_keys_match_the_key_table() {
  let declared: Vec<&str> = FEATURES.iter().map(|f| f.key).collect();
  let table = [
    keys::SPLIT_PROCESS,
    keys::OS_POLICY,
    keys::STRICT_VALIDATION,
    keys::BROKERED_PERMISSIONS,
    keys::HTTP3,
    keys::HTTPS_ONLY,
    keys::ZERO_COPY,
    keys::WEB_PLATFORM,
    keys::AUTOMATION,
  ];
  for key in table {
    assert!(
      declared.contains(&key),
      "key {key} declared in FEATURES but not in keys"
    );
  }
  assert_eq!(declared.len(), table.len(), "keys table must match FEATURES exactly");
}
