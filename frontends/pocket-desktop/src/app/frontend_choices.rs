//! Ordered choices rendered by the launcher. Android shares the test fixture only.
use super::{GameAnalysis, Screen};
use crate::deck_navigation::LibraryTab;

pub(super) fn library_tabs(
    gizmondo: usize,
    pocketpc: usize,
    wince: usize,
) -> [(LibraryTab, &'static str, Option<usize>); 4] {
    [
        (LibraryTab::Gizmondo, "Gizmondo", Some(gizmondo)),
        (LibraryTab::PocketPc, "PocketPC/WinMobile", Some(pocketpc)),
        (LibraryTab::WindowsCe, "WinCE Images", Some(wince)),
        (LibraryTab::Recordings, "Recordings", None),
    ]
}

pub(super) const PLATFORMS: [(Screen, &str); 2] = [
    (Screen::PocketPcOptions, "PocketPC/WinMobile"),
    (Screen::GizmondoOptions, "Gizmondo"),
];

type Section<'a> = (&'static str, &'a [(String, String)]);

pub(super) fn information(data: &GameAnalysis) -> [Section<'_>; 7] {
    [
        ("IDENTITY", &data.identity),
        ("EXECUTABLE", &data.executable),
        ("DEPENDENCIES", &data.dependencies),
        ("DISPLAY & GRAPHICS", &data.graphics),
        ("HARDWARE", &data.hardware),
        ("GAME DATA", &data.game_data),
        ("LANGUAGES", &data.languages),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_choices_match_reference() {
        let mut rows = Vec::new();
        let tabs = library_tabs(3, 5, 8);
        assert_eq!(tabs.map(|(_, _, n)| n), [Some(3), Some(5), Some(8), None]);
        for (index, (tab, label, count)) in tabs.iter().enumerate() {
            assert_eq!(tab.step(true), tabs[(index + 1) % tabs.len()].0);
            let group = if count.is_some() {
                "tab"
            } else {
                "desktop_tab"
            };
            rows.push(format!("{group}\t{tab:?}\t{label}"));
        }
        for (page, label) in PLATFORMS {
            let key = match page {
                Screen::PocketPcOptions => "pocketpc_options",
                Screen::GizmondoOptions => "gizmondo_options",
                _ => panic!("unexpected platform {page:?}"),
            };
            rows.push(format!("platform\t{key}\t{label}"));
        }
        // Distinct values catch a heading wired to the wrong field.
        let sample = |key: &str| vec![(key.to_owned(), String::new())];
        let data = GameAnalysis {
            identity: sample("identity"),
            executable: sample("executable"),
            dependencies: sample("dependencies"),
            graphics: sample("graphics"),
            hardware: sample("hardware"),
            game_data: sample("game_data"),
            languages: sample("languages"),
            ..Default::default()
        };
        for (title, items) in information(&data) {
            rows.push(format!("info\t{}\t{title}", items[0].0));
        }
        let expected =
            include_str!("../../../../crates/pocket-library/tests/data/frontend-parity.tsv");
        assert_eq!(rows, expected.lines().collect::<Vec<_>>());
    }
}
