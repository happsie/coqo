// SPDX-License-Identifier: Apache-2.0

//! Which of the sidebar's panes get a tab in the strip and which go into the
//! "More" list at its end (#1012). Coqo's own panes keep their whole titles;
//! when the strip runs out of room, the panes that do not fit move into the
//! list, mod panes first and from the end. The active pane always has a tab.

/// What one pane needs in the strip, and whether a mod added it.
#[derive(Clone, Copy, Debug)]
pub struct Need {
    pub width: f32,
    pub from_mod: bool,
}

/// For each pane (in strip order), whether it gets a tab. `avail` is the
/// strip's width, `gap` the space between tabs and `more` the width of the
/// "More" button, which is reserved as soon as one pane is moved into it.
pub fn split(needs: &[Need], active: Option<usize>, avail: f32, gap: f32, more: f32) -> Vec<bool> {
    let mut shown = vec![true; needs.len()];
    let used = |shown: &[bool], reserve: f32| -> f32 {
        let tabs: Vec<f32> = needs
            .iter()
            .zip(shown)
            .filter(|(_, s)| **s)
            .map(|(n, _)| n.width)
            .collect();
        let gaps = tabs.len().saturating_sub(1) as f32 * gap;
        tabs.iter().sum::<f32>() + gaps + reserve
    };
    if used(&shown, 0.) <= avail {
        return shown;
    }
    // Mod panes go first, last ones first, then Coqo's own the same way.
    let order: Vec<usize> = (0..needs.len())
        .rev()
        .filter(|&i| needs[i].from_mod)
        .chain((0..needs.len()).rev().filter(|&i| !needs[i].from_mod))
        .filter(|&i| Some(i) != active)
        .collect();
    for ix in order {
        if used(&shown, gap + more) <= avail {
            break;
        }
        shown[ix] = false;
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(width: f32, from_mod: bool) -> Need {
        Need { width, from_mod }
    }

    #[test]
    fn everything_fits() {
        assert_eq!(
            split(&[n(50., false), n(50., true)], None, 104., 4., 20.),
            [true, true]
        );
    }

    #[test]
    fn mod_panes_go_first_from_the_end() {
        let needs = [n(50., false), n(50., true), n(50., true)];
        // The three tabs need 158; two and More need 128, one and More 74.
        assert_eq!(split(&needs, Some(0), 140., 4., 20.), [true, true, false]);
        assert_eq!(split(&needs, Some(0), 100., 4., 20.), [true, false, false]);
    }

    #[test]
    fn the_active_pane_keeps_its_tab() {
        let needs = [n(50., false), n(50., false), n(50., true)];
        assert_eq!(split(&needs, Some(2), 100., 4., 20.), [false, false, true]);
        // Mod panes go before Coqo's own.
        assert_eq!(split(&needs, Some(0), 140., 4., 20.), [true, true, false]);
        assert_eq!(split(&needs, Some(1), 100., 4., 20.), [false, true, false]);
    }
}
