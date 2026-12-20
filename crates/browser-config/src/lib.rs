//! Typed feature configuration for rowser.
//!
//! Every switch the browser ships is declared once, in [`Feature`], with a
//! default, a risk tier, and a plain-language description. Today's surfaces
//! render label, key, and status; the description is declared for help text
//! no screen shows yet. Nothing else in the workspace invents its own
//! boolean: code asks the [`FeatureConfig`] whether a feature is on, and the
//! UI renders the same declaration list. This keeps the settings screen and
//! the enforcement path from drifting apart.
//!
//! Runtime toggles, not `cfg` flags. A browser that wants an `about:config`-style
//! page cannot use compile-time features for anything a user may toggle, so
//! features are resolved at runtime from a declared table. Compile-time Cargo
//! features remain available for genuinely optional *dependencies*, but never
//! for a user-facing switch.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// How much a feature can damage the user if they get it wrong. The UI sorts
/// and groups by this, and high-risk changes are the ones worth confirming.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RiskTier {
  /// Cosmetic or performance-only; safe to flip.
  Safe,
  /// May break individual sites or change web-visible behavior.
  Caution,
  /// Touches a security boundary; UI should warn before flips. Granting
  /// capability to external actors defaults off; protecting a boundary
  /// defaults on, so turning it off is the visible downgrade.
  Security,
}

/// One user-visible switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Feature {
  /// Stable machine key; renaming one is a breaking change, since keys are
  /// public API (see [`keys`]). Config-file persistence is future work:
  /// overrides live for the session only today.
  pub key: &'static str,
  /// Human label for the settings UI.
  pub label: &'static str,
  /// What the feature does. Intended as help text, but no surface renders
  /// descriptions yet: settings rows show label and state, the startup
  /// report and REPL show label and key.
  pub description: &'static str,
  pub tier: RiskTier,
  /// Whether any code path actually honours the switch.
  ///
  /// A feature can be declared, defaulted, and still be a no-op: the UI
  /// toggles it, but nothing reads it yet. Rendered as
  /// "planned" rather than on/off, because a user who flips a planned feature
  /// changes nothing and must not be told otherwise. Every `Planned` feature
  /// is on the roadmap; flipping one here is part of shipping its
  /// enforcement, and `planned_features_match_the_key_table` keeps the list
  /// honest.
  pub status: FeatureStatus,
  /// Value used when the user has not expressed a preference.
  pub default: bool,
}

/// Whether a declared feature is wired to enforcement yet.
///
/// Deliberately no `Default`: every feature row states its status
/// explicitly, and a defaulting `Enforced` would claim enforcement for a
/// feature nobody checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FeatureStatus {
  /// Enforcement reads this key; toggling it changes behaviour.
  Enforced,
  /// Declared and shown in the UI, but no code reads the key yet. The
  /// user-visible label is "planned".
  Planned,
}

/// Every feature rowser knows about. The single source of truth shared by
/// enforcement code and the settings UI.
///
/// `status` must match reality: a feature whose enforcement is still roadmap
/// work is `Planned`, whatever its `default`. The tutorial, the settings UI,
/// and the startup report all render from this table, so an inaccurate value
/// here is a claim the product makes to its users.
pub const FEATURES: &[Feature] = &[
  Feature {
    key: "process.model.split",
    label: "Separate content process",
    description: "Run web content out of the broker: a separate process \
            with a real engine, or a worker thread in stub builds. Stronger \
            isolation; uses more memory.",
    tier: RiskTier::Security,
    default: true,
    // Enforcement reads this key and drives the engine's topology (Servo's
    // own content-process machinery); what a given build/platform delivers
    // on top is reported separately (posture report, platform modules).
    status: FeatureStatus::Enforced,
  },
  Feature {
    key: "sandbox.os_policy",
    label: "OS-level sandbox",
    description: "Ask the engine to kernel-sandbox its content processes, \
            but only where it has a sandbox profile for this OS+arch AND \
            that chain is healthy enough to activate (x86-64 macOS \
            activates; x86-64 Linux declines by default because its gaol \
            chain is known unhealthy, see ADR-0001; ROWSER_CONTENT_SANDBOX=1 \
            forces it anyway; Apple Silicon is outside the engine's \
            matrix); elsewhere content runs uncontained.",
    tier: RiskTier::Security,
    default: true,
    // Enforcement reads this key, gated on the mirrored availability
    // matrix AND chain health (`content_confinement`): toggling changes
    // what the engine is asked to do, and it only confines where a
    // profile exists and its chain is activatable (x86-64 Linux declines
    // by default, ADR-0001). Reports keep availability, intent, chain
    // health, and enforcement distinct per platform.
    status: FeatureStatus::Enforced,
  },
  Feature {
    key: "sandbox.strict_validation",
    label: "Strict content validation",
    description: "Reject malformed or oversized messages from content \
            processes. Disabling this weakens the broker's trust boundary.",
    tier: RiskTier::Security,
    default: true,
    status: FeatureStatus::Enforced,
  },
  Feature {
    key: "permissions.brokered",
    label: "Brokered permissions",
    description: "Route geolocation, camera, microphone, clipboard and \
            notification grants through the broker instead of granting directly.",
    tier: RiskTier::Security,
    default: true,
    status: FeatureStatus::Enforced,
  },
  Feature {
    key: "network.http3",
    label: "HTTP/3",
    description: "Use QUIC/HTTP3 where available. Falls back to TCP on failure.",
    tier: RiskTier::Caution,
    default: true,
    status: FeatureStatus::Planned,
  },
  Feature {
    key: "network.https_only",
    label: "Require HTTPS",
    description: "Address-bar inputs that are bare hosts load over https \
            first. Off: a failed https load retries once over http; on: \
            never. This governs address-bar inference only: a URL typed \
            with an explicit scheme loads as typed.",
    tier: RiskTier::Security,
    default: false,
    status: FeatureStatus::Enforced,
  },
  Feature {
    key: "render.zero_copy",
    label: "Zero-copy frame handoff",
    description: "Share frames via GPU texture or shared memory instead of \
            copying pixels across the process boundary.",
    tier: RiskTier::Caution,
    default: true,
    status: FeatureStatus::Planned,
  },
  Feature {
    key: "experimental.web_platform",
    label: "Experimental web platform features",
    description: "Enable unfinished or in-flux web platform features. \
            Expect sites to break.",
    tier: RiskTier::Caution,
    default: false,
    status: FeatureStatus::Planned,
  },
  Feature {
    key: "automation.enabled",
    label: "Browser automation",
    description: "Let external drivers (test harnesses, LLM agents) \
            control the browser through the typed protocol seam. A driver \
            with this on can navigate, send input, and capture frames.",
    tier: RiskTier::Security,
    default: false,
    status: FeatureStatus::Enforced,
  },
];

/// Machine keys of every declared feature. Enforcement code and the settings
/// UI reference these constants instead of re-spelling the key: a typo in a
/// re-spelled key resolves to `false` in `is_enabled`, which would silently
/// disable the toggle it names.
pub mod keys {
  /// Separate content process (process model, ADR-0001).
  pub const SPLIT_PROCESS: &str = "process.model.split";
  /// OS-level sandbox policy.
  pub const OS_POLICY: &str = "sandbox.os_policy";
  /// Strict content validation.
  pub const STRICT_VALIDATION: &str = "sandbox.strict_validation";
  /// Brokered permissions.
  pub const BROKERED_PERMISSIONS: &str = "permissions.brokered";
  /// HTTP/3.
  pub const HTTP3: &str = "network.http3";
  /// Require HTTPS (address-bar scheme inference).
  pub const HTTPS_ONLY: &str = "network.https_only";
  /// Zero-copy frame handoff.
  pub const ZERO_COPY: &str = "render.zero_copy";
  /// Experimental web platform features.
  pub const WEB_PLATFORM: &str = "experimental.web_platform";
  /// Browser automation (ADR-0006).
  pub const AUTOMATION: &str = "automation.enabled";
}

/// Machine key of the automation toggle (ADR-0006). Enforcement code and
/// the settings UI reference this constant instead of re-spelling the key.
pub const AUTOMATION_ENABLED_KEY: &str = keys::AUTOMATION;

/// Whether toggling `key` only takes effect on the next launch. Topology
/// (`process.model.split`) and confinement (`sandbox.os_policy`) are decided
/// when the engine worker is spawned, so a running session cannot honour a
/// change to them mid-session. Every shell must surface that instead of
/// implying an instant switch.
pub fn takes_effect_at_launch(key: &str) -> bool {
  key == keys::SPLIT_PROCESS || key == keys::OS_POLICY
}

/// The browser's display name: the single source of truth for every
/// user-visible occurrence in code — window title, startup report, and
/// operator-facing messages. Shells and the binary render from here; no
/// other code spells the name.
///
/// Renaming the browser is mechanical but deliberately multi-step. The
/// app crate and its folder (`crates/browser-entry`) are product-neutral
/// and stable — they never change on a rename. Only the product-facing
/// identity moves:
/// 1. This constant.
/// 2. The binary target: `[[bin]] name` in
///    `crates/browser-entry/Cargo.toml` (the executable users run).
/// 3. Env-var prefixes derived from the name (`ROWSER_LOG`,
///    `ROWSER_HEADLESS`), spelled in the binary's `main.rs`.
/// 4. Docs and CI that name the product: README, AGENTS.md, `docs/`, and
///    the release artifact names in `.github/workflows/release.yml`. The
///    `-p browser-entry` build flag and the crate folder are stable.
pub const BROWSER_NAME: &str = "rowser";

/// The user's colour-scheme preference.
///
/// A user preference, so it lives with the feature table rather than in a
/// UI crate: the settings screen and the shell read the same declaration.
/// `System` resolves at launch (currently dark); following the OS live and
/// adding palettes are future changes to this enum, not to widget code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
  /// Resolve from the environment at launch.
  #[default]
  System,
  Dark,
  Light,
}

impl Feature {
  /// Look up a declared feature by its machine key.
  pub fn by_key(key: &str) -> Option<&'static Feature> {
    FEATURES.iter().find(|f| f.key == key)
  }
}

/// Resolved feature state: declared defaults overlaid with user overrides.
///
/// Unknown keys are retained rather than dropped, so settings serialized by
/// a newer build are kept when an older one deserializes them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeatureConfig {
  #[serde(default)]
  overrides: HashMap<String, bool>,
  /// Colour-scheme preference. Kept beside the feature table so appearance
  /// settings live with the other user-configurable declarations.
  #[serde(default)]
  theme: ThemePreference,
}

impl FeatureConfig {
  /// Defaults only, with no user overrides.
  pub fn with_defaults() -> Self {
    Self::default()
  }

  /// Whether a feature is currently enabled.
  ///
  /// An unknown key resolves to `false`: an undeclared feature must not
  /// silently turn itself on.
  pub fn is_enabled(&self, key: &str) -> bool {
    match (self.overrides.get(key), Feature::by_key(key)) {
      (Some(&on), _) => on,
      (None, Some(feature)) => feature.default,
      (None, None) => false,
    }
  }

  /// Override a feature. Returns `false` if the key is not declared, so a
  /// typo'd setting can never be recorded.
  pub fn set(&mut self, key: &str, enabled: bool) -> bool {
    if Feature::by_key(key).is_none() {
      return false;
    }
    self.overrides.insert(key.to_owned(), enabled);
    true
  }

  /// The colour-scheme preference in effect.
  pub fn theme(&self) -> ThemePreference {
    self.theme
  }

  /// Set the colour-scheme preference.
  pub fn set_theme(&mut self, theme: ThemePreference) {
    self.theme = theme;
  }

  /// Drop any override, returning the user to shipped defaults — including
  /// the colour-scheme preference.
  pub fn reset(&mut self) {
    self.overrides.clear();
    self.theme = ThemePreference::default();
  }

  /// Whether any override differs from the declared default. Drives the
  /// "some settings customized" indicator in the UI.
  pub fn is_customized(&self) -> bool {
    self
      .overrides
      .iter()
      .any(|(key, &value)| Feature::by_key(key).is_none_or(|f| f.default != value))
  }

  /// Rows for the settings UI, in tier order, with effective values.
  pub fn rows(&self) -> Vec<FeatureRow> {
    let mut rows: Vec<FeatureRow> = FEATURES
      .iter()
      .map(|feature| FeatureRow {
        key: feature.key,
        label: feature.label,
        description: feature.description,
        tier: feature.tier,
        status: feature.status,
        enabled: self.is_enabled(feature.key),
        is_default: self.overrides.get(feature.key).is_none_or(|&v| v == feature.default),
      })
      .collect();
    rows.sort_by(|a, b| a.tier.cmp(&b.tier).then(a.label.cmp(b.label)));
    rows
  }
}

/// A single rendered settings row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureRow {
  pub key: &'static str,
  pub label: &'static str,
  pub description: &'static str,
  pub tier: RiskTier,
  /// Whether enforcement honours this key yet (see [`Feature::status`]).
  pub status: FeatureStatus,
  pub enabled: bool,
  /// Whether the current value is just the shipped default.
  pub is_default: bool,
}

// Tests may expect(): a panic there is the failure signal, not a crash in
// shipped code. The workspace-wide `expect_used` lint stays on for libs.
#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests;
