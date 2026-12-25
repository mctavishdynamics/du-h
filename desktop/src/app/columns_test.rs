//! The two halves: columns, tiles, details, the tabs, and what is changed
//! in the row and taken back.

use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, point};

use super::tests::{Fake, file, living, opened, pause, press, rows, spot, spots, until, vault};
use super::*;

fn views(fake: &Fake, view: &str) -> Vec<Value> {
    fake.asked.lock().unwrap().iter().filter(|r| text(r, "view") == view).map(|r| r["params"].clone()).collect()
}

fn picked(d: &Drive) -> Vec<String> {
    let mut all: Vec<String> = d.list.selected.iter().cloned().collect();
    all.sort();
    all
}

fn hold(at: gpui::Point<gpui::Pixels>, control: bool, cx: &mut VisualTestContext) {
    cx.simulate_click(at, Modifiers { control, ..Default::default() });
    cx.run_until_parked();
}

#[gpui::test]
fn each_folder_on_the_way_has_a_column(cx: &mut TestAppContext) {
    let fake = Fake::start(living());
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    // One press opens a folder; a file is shown instead.
    press("row-0", cx);
    until("the folder", &drive, cx, |d| rows(d) == ["in", "inner.txt"]);
    press("row-0", cx);
    until("the one in it", &drive, cx, |d| d.list.folder == "in" && d.list.ready());
    assert_eq!((spot("in-0-0", cx).label, spot("in-1-0", cx).label), ("dir".into(), "in".into()));
    assert!(!spots("This folder is empty", cx).is_empty());
    // A file in a column before opens its folder and is selected there.
    press("in-0-1", cx);
    until("the file", &drive, cx, |d| d.list.folder == "top" && picked(d) == ["a.txt"]);
    assert!(spots("in-0-0", cx).is_empty());
    // Back leads to where one was.
    cx.simulate_keystrokes("alt-left");
    until("the way back", &drive, cx, |d| d.list.folder == "in");
}

#[gpui::test]
fn right_and_left_go_through_the_columns(cx: &mut TestAppContext) {
    let fake = Fake::start(living());
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    cx.simulate_keystrokes("home right");
    until("the folder", &drive, cx, |d| d.list.folder == "dir" && picked(d) == ["in"]);
    cx.simulate_keystrokes("down");
    // Right on a file goes nowhere.
    cx.simulate_keystrokes("right");
    drive.read_with(cx, |d, _| assert!(d.list.folder == "dir" && picked(d) == ["inner.txt"]));
    cx.simulate_keystrokes("left");
    until("the top", &drive, cx, |d| d.list.folder == "top" && picked(d) == ["dir"]);
}

#[gpui::test]
fn a_name_is_typed_in_its_row_and_a_taken_one_is_said(cx: &mut TestAppContext) {
    let fake = Fake::start(living());
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("row-1", cx);
    cx.simulate_keystrokes("f2");
    // The end of the name is not selected and stays.
    cx.simulate_input("b");
    until("the reason", &drive, cx, |d| d.naming.as_ref().is_some_and(|n| n.why.contains("b.txt is in this folder already")));
    assert!(!spots("bad-name", cx).is_empty());
    cx.simulate_keystrokes("enter");
    pause(cx, 100);
    assert!(views(&fake, "renameItem").is_empty() && drive.read_with(cx, |d, _| d.naming.is_some()));
    cx.simulate_input("c");
    until("a free name", &drive, cx, |d| d.naming.as_ref().is_some_and(|n| n.why.is_empty()));
    cx.simulate_keystrokes("enter");
    until("the name", &drive, cx, |d| rows(d) == ["dir", "b.txt", "bc.txt"] && !d.steps.is_empty());
    assert_eq!(views(&fake, "renameItem"), [json!({"id": "a.txt", "name": "bc.txt"})]);
    // Escape leaves everything as it was, and so does a press elsewhere on
    // a name that cannot be.
    cx.simulate_keystrokes("f2");
    cx.simulate_input("x");
    cx.simulate_keystrokes("escape");
    drive.read_with(cx, |d, _| assert!(d.naming.is_none()));
    cx.simulate_keystrokes("f2 ctrl-a");
    cx.simulate_input("b.txt");
    press("panel-name", cx);
    until("the end of it", &drive, cx, |d| d.naming.is_none() && d.toast().contains("The name was not changed."));
    // On a name that can be, that press keeps it.
    cx.simulate_keystrokes("f2 ctrl-a");
    cx.simulate_input("z.txt");
    press("panel-name", cx);
    until("the next name", &drive, cx, |d| rows(d) == ["dir", "b.txt", "z.txt"]);
    assert_eq!(views(&fake, "renameItem").len(), 2);
}

#[gpui::test]
fn a_new_folder_gets_its_name_in_the_list(cx: &mut TestAppContext) {
    let fake = Fake::start(living());
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("new-folder", cx);
    cx.simulate_keystrokes("enter");
    drive.read_with(cx, |d, _| assert!(d.names(None), "an empty name is none"));
    cx.simulate_input("Beach");
    cx.simulate_keystrokes("enter");
    until("the folder", &drive, cx, |d| rows(d) == ["Beach", "dir", "a.txt", "b.txt"] && d.list.selected.len() == 1);
    // Nothing typed and a press elsewhere make none.
    press("new-folder", cx);
    press("panel-name", cx);
    drive.read_with(cx, |d, _| assert!(d.naming.is_none()));
    pause(cx, 100);
    assert_eq!(views(&fake, "newFolder").len(), 1);
}

#[gpui::test]
fn several_steps_are_taken_back_and_a_changed_one_is_left_out(cx: &mut TestAppContext) {
    let fake = Fake::start(living());
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    let steps = |d: &Drive, n: usize| d.steps.len() == n && !d.runs("undo");
    press("row-1", cx);
    cx.simulate_keystrokes("f2 ctrl-a");
    cx.simulate_input("one.txt");
    cx.simulate_keystrokes("enter");
    until("the first step", &drive, cx, |d| steps(d, 1) && rows(d) == ["dir", "b.txt", "one.txt"]);
    press("row-1", cx);
    cx.simulate_keystrokes("delete");
    until("the second step", &drive, cx, |d| steps(d, 2) && rows(d) == ["dir", "one.txt"]);
    // The keyboard is on the item after the one that went.
    drive.read_with(cx, |d, _| assert_eq!(d.list.cursor, 1));
    // Both messages are there, each with its own way back.
    drive.read_with(cx, |d, _| assert_eq!(d.toasts.iter().filter(|x| x.undo.is_some()).count(), 2));
    cx.simulate_keystrokes("ctrl-z");
    until("the file again", &drive, cx, |d| steps(d, 1) && rows(d) == ["dir", "b.txt", "one.txt"]);
    // Meanwhile another device gave it another name.
    drive.update(cx, |d, cx| d.ask(Drive::view_change("renameItem", json!({"id": "a.txt", "name": "other.txt"})), cx, |d, _, cx| d.load(cx)));
    until("the other name", &drive, cx, |d| rows(d).contains(&"other.txt"));
    cx.simulate_keystrokes("ctrl-z");
    until("the reason", &drive, cx, |d| d.toast().contains("because the item changed since") && steps(d, 0));
    assert!(drive.read_with(cx, |d, _| rows(d).contains(&"other.txt")));
    assert_eq!(views(&fake, "renameItem").len(), 2);
}

#[gpui::test]
fn no_folder_moves_into_itself(cx: &mut TestAppContext) {
    let fake = Fake::start(living());
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    // The open folder has its actions in the details.
    press("row-0", cx);
    until("the folder", &drive, cx, |d| d.list.folder == "dir" && d.list.ready());
    press("side-move", cx);
    until("the dialog", &drive, cx, |d| d.dialogs.is_open());
    assert!(!spots("Move dir to", cx).is_empty());
    // It is there already, and a press on itself opens nothing.
    press("to-0-0", cx);
    press("modal-ok", cx);
    pause(cx, 100);
    drive.read_with(cx, |d, _| assert_eq!(d.chosen_folder(), Some(("top".into(), false))));
    assert!(views(&fake, "moveItem").is_empty());
    // The filter names neither it nor what it holds.
    cx.simulate_input("i");
    assert!(spots("to-0", cx).is_empty());
    cx.simulate_keystrokes("escape");
    // An item of it can go to the folder beside, chosen with the arrows.
    press("row-1", cx);
    press("side-move", cx);
    until("the dialog", &drive, cx, |d| d.dialogs.is_open());
    drive.read_with(cx, |d, _| assert_eq!(d.chosen_folder(), Some(("dir".into(), false))));
    cx.simulate_keystrokes("right enter");
    until("the move", &drive, cx, |d| d.toast() == "Moved inner.txt to in.");
    assert_eq!(views(&fake, "moveItem"), [json!({"ids": ["inner.txt"], "folder": "in"})]);
}

#[gpui::test]
fn the_open_folder_goes_to_the_trash_and_the_one_above_shows(cx: &mut TestAppContext) {
    let fake = Fake::start(living());
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    // The vault itself has no action.
    assert!(spots("side-trash", cx).is_empty() && spots("side-download", cx).is_empty());
    press("row-0", cx);
    until("the folder", &drive, cx, |d| d.list.folder == "dir" && d.list.ready());
    press("side-download", cx);
    cx.simulate_path_prompt_response(|_| Some(vec!["/tmp".into()]));
    until("the download", &drive, cx, |_| fake.count(|r| text(r, "op") == "download" && r["path"] == "/dir") == 1);
    press("side-trash", cx);
    until("the folder above", &drive, cx, |d| d.list.folder == "top" && rows(d) == ["a.txt", "b.txt"] && !d.steps.is_empty());
    press("undo", cx);
    until("the way back", &drive, cx, |d| rows(d) == ["dir", "a.txt", "b.txt"]);
}

#[gpui::test]
fn space_shows_a_file_over_the_whole_window(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    // A folder has no preview.
    cx.simulate_keystrokes("home space");
    drive.read_with(cx, |d, _| assert!(!d.full));
    cx.simulate_keystrokes("down space");
    drive.read_with(cx, |d, _| assert!(d.full && picked(d) == ["a.txt"]));
    assert!(!spots("viewer-close", cx).is_empty() && spots("row-0", cx).is_empty());
    cx.simulate_keystrokes("right");
    drive.read_with(cx, |d, _| assert!(d.full && picked(d) == ["b.txt"]));
    // No key changes what lies behind it.
    cx.simulate_keystrokes("delete right space");
    drive.read_with(cx, |d, _| assert!(!d.full && picked(d) == ["b.txt"]));
    assert!(views(&fake, "trashItem").is_empty());
    press("full-screen", cx);
    cx.simulate_keystrokes("escape");
    drive.read_with(cx, |d, _| assert!(!d.full && picked(d) == ["b.txt"]));
    // The list has the keyboard again.
    cx.simulate_keystrokes("up");
    drive.read_with(cx, |d, _| assert_eq!(picked(d), ["a.txt"]));
}

#[gpui::test]
fn tiles_select_several_and_stay(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    let (a, b) = (spot("tile-1", cx).at.center(), spot("tile-2", cx).at.center());
    hold(a, true, cx);
    hold(b, true, cx);
    drive.read_with(cx, |d, _| assert_eq!(picked(d), ["a.txt", "b.txt"]));
    assert!(!spots("tile-0", cx).is_empty() && !spots("2 items selected", cx).is_empty());
    assert_eq!(spot("matches", cx).label, "2 of 3 items");
    // A press on one shows it large; a second one of the same double press
    // opens no other file that came to its place.
    cx.simulate_click(a, Modifiers::default());
    cx.run_until_parked();
    assert!(!spots("full-screen", cx).is_empty() && spots("tile-1", cx).is_empty());
    drive.read_with(cx, |d, _| assert_eq!(picked(d), ["a.txt"]));
    // From the columns the same selection shows only those.
    press("row-1", cx);
    hold(spot("row-2", cx).at.center(), true, cx);
    assert!(spots("tile-0", cx).is_empty() && !spots("tile-2", cx).is_empty());
}

#[gpui::test]
fn a_tab_leads_back_and_then_to_the_top(cx: &mut TestAppContext) {
    let fake = Fake::start(living());
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("row-0", cx);
    until("the folder", &drive, cx, |d| d.list.folder == "dir" && d.list.ready());
    press("nav-recent", cx);
    drive.read_with(cx, |d, _| assert!(d.view == View::Recent));
    press("root", cx);
    until("the folder again", &drive, cx, |d| d.view == View::Files && d.list.folder == "dir");
    press("root", cx);
    until("the top", &drive, cx, |d| d.list.folder == "top");
}

#[gpui::test]
fn a_rest_on_a_tab_shows_what_is_in_it(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "view") {
        "trashList" => Ok(json!({"size": 1, "items": [{"id": "x", "name": "x.txt", "kind": "file", "from": "/", "at": 1, "trashed": 1, "size": 1, "daysLeft": 9}]})),
        "recent" => Ok(json!({"entries": [file("new.txt")]})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    let to = |name: &str, cx: &mut VisualTestContext| {
        let at = spot(name, cx).at.center();
        cx.simulate_mouse_move(at, None, Modifiers::default());
    };
    // The open one has none, and a pointer that only passes shows none.
    to("root", cx);
    pause(cx, 400);
    assert!(spots("peek", cx).is_empty());
    to("nav-trash", cx);
    pause(cx, 100);
    to("nav-lock", cx);
    pause(cx, 400);
    assert!(spots("peek", cx).is_empty());
    to("nav-trash", cx);
    until("the look", &drive, cx, |d| d.peek.as_ref().is_some_and(|p| p.shows && p.total == Some(1)));
    assert_eq!(spot("peek-0", cx).label, "x.txt");
    // It goes along to the next tab, and one can go into it.
    to("nav-recent", cx);
    until("the next look", &drive, cx, |d| d.peek.as_ref().is_some_and(|p| p.view == View::Recent && p.total == Some(1)));
    to("peek-0", cx);
    pause(cx, 400);
    press("peek-0", cx);
    until("the file", &drive, cx, |d| d.view == View::Recent && picked(d) == ["new.txt"] && d.peek.is_none());
}

#[gpui::test]
fn the_columns_keep_the_height_that_was_chosen(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    let at = spot("divider", cx).at.center();
    let low = drive.read_with(cx, |d, _| d.halves().1);
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    for up in [10., 60., 100.] {
        cx.simulate_mouse_move(at - point(px(0.), px(up)), MouseButton::Left, Modifiers::default());
    }
    cx.simulate_mouse_up(at - point(px(0.), px(100.)), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let now = drive.read_with(cx, |d, _| d.halves().1);
    assert!((now - low - 100.).abs() < 6., "{low} {now}");
    pause(cx, 700);
    assert_eq!(read(&fake.paths.state).shape.low, Some(now));
    // However far it goes, both halves keep their least height.
    cx.simulate_resize(gpui::size(px(900.), px(420.)));
    cx.run_until_parked();
    drive.read_with(cx, |d, _| assert!(d.halves().0 >= 168. && d.halves().1 >= 120.));
}

#[gpui::test]
fn the_path_leads_back_to_the_results(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "view") {
        "search" => Ok(json!({"entries": [file("z.txt"), {"id": "dir", "name": "dir", "kind": "folder", "path": "/dir"}], "coverage": {"indexed": 1, "total": 1}})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    cx.simulate_keystrokes("ctrl-f");
    cx.simulate_input("some words");
    until("the matches", &drive, cx, |d| d.list.found.is_some() && !d.searching);
    assert!(spots("results", cx).is_empty());
    press("row-1", cx);
    until("the folder", &drive, cx, |d| d.list.folder == "dir" && d.list.found.is_none());
    assert_eq!(spot("results", cx).label, "Results for “some words”");
    press("results", cx);
    until("the matches again", &drive, cx, |d| d.list.found.is_some() && picked(d) == ["dir"]);
    assert_eq!(drive.read_with(cx, |d, _| rows(d).len()), 2);
}

#[gpui::test]
fn the_name_of_a_transfer_keeps_its_room(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "jobs" => Ok(json!({"jobs": [{"id": 1, "name": "A very long name of a file that no foot has room for.zip", "direction": "upload", "state": "transferring", "size": 100, "confirmedBytes": 40, "dest": "/other"}]})),
        // One device with full access, so that there is a notice, too.
        _ if text(r, "view") == "vault" => vault(r).map(|mut v| {
            v["ownerDevices"] = json!(1);
            v
        }),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    until("the rows", &drive, cx, |d| !d.jobs.is_empty());
    // The letters of the test are wider than those of the window.
    for width in [1440., 1180., 1000., 900., 780.] {
        cx.simulate_resize(gpui::size(px(width), px(700.)));
        let at = spot("nav-transfers", cx).at;
        assert!(at.size.width > px(130.) && at.right() < px(width), "{width}: {at:?}");
        assert!(spot("nav-lock", cx).at.right() < px(width), "{width}");
    }
    assert!(drive.read_with(cx, |d, _| d.transfer_words()).ends_with(".zip, 40%"));
}

#[gpui::test]
fn no_row_moves_while_the_pointer_is_over_the_tiles_or_the_columns(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    let job = |n: i64, name: &str, state: &str| json!({"job": n, "name": name, "state": state, "direction": "upload", "dest": "/"});
    let names = |d: &Drive| d.list.rows.iter().map(|e| text(e, "name").to_string()).collect::<Vec<_>>();
    for place in ["tile-1", "row-1"] {
        let first = drive.update(cx, |d, cx| {
            d.list.transfers(&[job(1, "z.txt", "transferring"), job(2, "y.txt", "transferring")]);
            cx.notify();
            d.list.listing.clone()
        });
        cx.run_until_parked();
        let before = drive.read_with(cx, |d, _| names(d));
        assert_eq!(before, ["dir", "z.txt", "y.txt", "a.txt", "b.txt"]);
        let at = spot(place, cx).at.center();
        cx.simulate_mouse_move(at, None, Modifiers::default());
        // One upload ends, and its file is in the folder now.
        drive.update(cx, |d, cx| {
            d.list.transfers(&[job(1, "z.txt", "complete"), job(2, "y.txt", "transferring")]);
            let mut now = first.clone();
            now["entries"].as_array_mut().unwrap().push(json!({"id": "z.txt", "name": "z.txt", "kind": "file"}));
            let asked = d.list.folder.clone();
            d.list.read(&asked, Ok(now));
            cx.notify();
        });
        assert_eq!(drive.read_with(cx, |d, _| names(d)), before, "{place}");
        let at = spot("field", cx).at.center();
        cx.simulate_mouse_move(at, None, Modifiers::default());
        assert_eq!(drive.read_with(cx, |d, _| names(d)), ["dir", "y.txt", "a.txt", "b.txt", "z.txt"], "{place}");
        drive.update(cx, |d, cx| {
            let asked = d.list.folder.clone();
            d.list.read(&asked, Ok(first.clone()));
            cx.notify();
        });
    }
}
