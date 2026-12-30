use super::*;
use pocket_library::GamePlatform::{self, Gizmondo, PocketPc, WindowsCe};
use std::path::Path;

fn game(id: &str, platform: GamePlatform) -> GameEntry {
    serde_json::from_value(serde_json::json!({
        "platform": platform, "id": id, "display_name": id,
        "executable": "game.exe", "source_cab": "game.cab"
    }))
    .unwrap()
}

fn visible(entries: &[GameEntry], tab: LibraryTab, query: &str) -> Vec<usize> {
    let catalogue = Catalogue::prepare(entries, |game| {
        assert!(!game.is_windows_ce());
        is_gizmondo_game(game, Path::new("."))
    });
    let mut games = catalogue.into_games(tab).unwrap();
    library_search::filter(&mut games, query, |i| &entries[i].display_name);
    games
}

#[test]
fn empty_library_has_no_selection_and_recordings_has_its_own_gallery() {
    let mut selected = Some("removed".to_owned());
    let games = visible(&[], LibraryTab::PocketPc, "");
    reconcile_selection(&mut selected, &games, &[]);
    assert_eq!(selected, None);
    assert_eq!(initial_tab(&[], Path::new(".")), LibraryTab::PocketPc);
    assert!(Catalogue::default()
        .into_games(LibraryTab::Recordings)
        .is_none());
}

#[test]
fn deleting_last_game_does_not_select_another_platform() {
    let mut entries = vec![game("card", Gizmondo), game("image", WindowsCe)];
    let mut selected = Some(entries.remove(0).id);
    let games = visible(&entries, LibraryTab::Gizmondo, "");
    reconcile_selection(&mut selected, &games, &entries);
    assert_eq!(selected, None);
    assert_eq!(visible(&entries, LibraryTab::WindowsCe, ""), [0]);
}

#[test]
fn filter_falls_back_to_first_match_in_catalogue_order() {
    let entries = [
        game("other", PocketPc),
        game("race", Gizmondo),
        game("race2", PocketPc),
        game("race1", PocketPc),
    ];
    let mut selected = Some("other".to_owned());
    let games = visible(&entries, LibraryTab::PocketPc, " RAC ");
    assert_eq!(games, [2, 3]);
    reconcile_selection(&mut selected, &games, &entries);
    assert_eq!(selected.as_deref(), Some("race2"));
    let games = visible(&entries, LibraryTab::PocketPc, "missing");
    reconcile_selection(&mut selected, &games, &entries);
    assert_eq!(selected, None);
}

#[test]
fn renamed_game_keeps_focus_by_id_when_its_index_changes() {
    let mut entries = [game("first", PocketPc), game("second", PocketPc)];
    let mut selected = Some("first".to_owned());
    entries[0].display_name = "Zebra".into();
    entries.swap(0, 1);
    let games = visible(&entries, LibraryTab::PocketPc, "");
    reconcile_selection(&mut selected, &games, &entries);
    assert_eq!(selected.as_deref(), Some("first"));
    let games = visible(&entries, LibraryTab::PocketPc, "second");
    reconcile_selection(&mut selected, &games, &entries);
    assert_eq!(selected.as_deref(), Some("second"));
}

#[test]
fn startup_prefers_the_first_gizmondo_card_when_present() {
    let entries = [
        game("app", PocketPc),
        game("card", Gizmondo),
        game("next", Gizmondo),
    ];
    let mut selected = None;
    let tab = initial_tab(&entries, Path::new("."));
    let games = visible(&entries, tab, "");
    reconcile_selection(&mut selected, &games, &entries);
    assert_eq!(selected.as_deref(), Some("card"));
    assert_eq!(
        initial_tab(&entries[..1], Path::new(".")),
        LibraryTab::PocketPc
    );
}
