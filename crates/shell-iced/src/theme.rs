//! Design tokens for the iced frontend.
//!
//! One source of truth for the visual constants the UI uses: window
//! geometry, spacing scale, corner radii, typography sizes, and the
//! palette-mode mapping. Widgets reference these named tokens instead of
//! magic numbers, so the look stays consistent and a future theme switch
//! is a palette change, not a code hunt.
//!
//! The reference skin is Fluent-inspired (generous padding, modest radii,
//! one accent colour). The *preference* (system/dark/light) is owned by
//! `browser-config` alongside the feature table; this module only maps that
//! preference onto iced's built-in palettes and fixes the layout geometry,
//! so every palette renders the same sizes.

use browser_config::ThemePreference;
use iced::Theme;
use iced::widget::container;

/// A container style with the token corner radius, for panels that want the
/// design-language radius rather than iced's built-in `rounded_box` (which
/// hardcodes 2 pt). Built on the theme palette so it follows the active
/// theme automatically.
pub fn panel(theme: &Theme) -> container::Style {
  let palette = theme.extended_palette();
  container::Style {
    background: Some(palette.background.weak.color.into()),
    text_color: Some(palette.background.weak.text),
    border: iced::border::rounded(radius::MD),
    ..container::Style::default()
  }
}

/// Window geometry, in logical points. The minimum keeps the tab strip and
/// address bar usable on small displays.
pub mod window {
  use iced::Size;

  /// Default window size at launch.
  pub const SIZE: Size = Size::new(1100.0, 720.0);
  /// Smallest usable window; below this the chrome breaks.
  pub const MIN_SIZE: Size = Size::new(640.0, 400.0);
}

/// Spacing scale, in logical points. 4 pt is the base unit; every gap,
/// padding, and indent in the UI is a multiple of it.
pub mod spacing {
  /// Base unit (1x).
  pub const XS: f32 = 4.0;
  /// 2x — between tightly related elements.
  pub const SM: f32 = 8.0;
  /// 3x — standard padding inside rows and panels.
  pub const MD: f32 = 12.0;
  /// 4x — separation between major regions.
  pub const LG: f32 = 16.0;
  /// 5x — generous separation (page margins).
  pub const XL: f32 = 20.0;
  /// No gap — for regions that must sit flush against each other.
  pub const NONE: f32 = 0.0;
}

/// Corner radii, in logical points. Kept small and uniform: browsers read
/// as dense tooling, not card decks.
pub mod radius {
  /// Buttons and small controls.
  pub const SM: f32 = 4.0;
  /// Panels, cards, rounded containers.
  pub const MD: f32 = 8.0;
}

/// Typography sizes, in logical points.
pub mod typography {
  /// Tab labels and toolbar text.
  pub const BODY: f32 = 14.0;
  /// Placeholder/secondary text.
  pub const SMALL: f32 = 12.0;
  /// Emphasised inline text (URL in the viewport placeholder).
  pub const TITLE: f32 = 20.0;
  /// Section headings (e.g. the Settings title).
  pub const HEADING: f32 = 24.0;
}

/// Map the centralized [`ThemePreference`] onto an iced theme.
///
/// The preference is declared in `browser-config`; this is the single place
/// that translates it into a rendered palette. `System` resolves to dark
/// for now — live OS detection is not wired yet, and the resolution is
/// logged so it is never mistaken for real system detection.
pub fn iced_theme(preference: ThemePreference) -> Theme {
  match preference {
    ThemePreference::System => {
      log::debug!("theme preference 'system' not yet resolved from the OS; using dark");
      Theme::Dark
    }
    ThemePreference::Dark => Theme::Dark,
    ThemePreference::Light => Theme::Light,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// The preference mapping is total: every declared preference resolves to
  /// a theme, and `System` currently resolves to dark (documented, logged).
  #[test]
  fn every_preference_maps_to_a_theme() {
    let preferences = [ThemePreference::System, ThemePreference::Dark, ThemePreference::Light];
    for preference in preferences {
      let _ = iced_theme(preference);
    }
    assert_eq!(iced_theme(ThemePreference::System), Theme::Dark);
    assert_eq!(iced_theme(ThemePreference::Dark), Theme::Dark);
    assert_eq!(iced_theme(ThemePreference::Light), Theme::Light);
  }

  /// The default preference is `System`: a fresh config must not silently
  /// pick a light or dark palette before the user chooses.
  #[test]
  fn default_preference_is_system() {
    assert_eq!(ThemePreference::default(), ThemePreference::System);
  }

  /// The panel style builds on the theme palette: it must produce a
  /// background and text colour for any theme, not panic.
  #[test]
  fn panel_style_builds_for_every_theme() {
    for preference in [ThemePreference::System, ThemePreference::Dark, ThemePreference::Light] {
      let theme = iced_theme(preference);
      let style = panel(&theme);
      assert!(style.background.is_some());
      assert!(style.text_color.is_some());
    }
  }
}
