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
