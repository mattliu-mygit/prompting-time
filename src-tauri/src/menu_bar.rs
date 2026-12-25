//! The menu bar extra: Prompting Time's icon on the right of the macOS menu bar. Its menu lists the
//! chats waiting on you with how many items need you, the chats that run, and the most recent
//! others; then each background agent with its status, its Pause or Resume (Start while it is
//! stopped) and Poll now; then Open Prompting Time and Quit. The window sends what its sidebar shows
//! (`UpdateMenuBarRequest`), so the menu reads the same chat and plugin status in the same words. A
//! choice that acts on an agent or opens a chat or a screen goes back to the window as a
//! `MenuBarCommand`, which the window runs as the sidebar would.
//!
//! The app menu's Settings… (⌘,) comes back to the window the same way, as `OpenSettings`, and
//! the View menu's Appearance items as `Appearance`; the window checks the one it shows
//! (`show_appearance`).
//!
//! The icon is a template image: macOS draws it in the menu bar's own color, so it suits light and
//! dark menu bars, and a dot marks it while a chat waits on you or an agent fails, is blocked, or
//! can't start.

use std::sync::{Mutex, PoisonError};

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, MenuItemKind, PredefinedMenuItem, Submenu};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::{
    Appearance, MenuBarChat, MenuBarCommand, MenuBarSection, UpdateMenuBarRequest,
};

/// The event that carries a `MenuBarCommand` to the window.
pub const MENU_BAR_EVENT: &str = "prompting-time://menu-bar";
const TRAY_ID: &str = "background-agents";
const OPEN_ID: &str = "open";
const QUIT_ID: &str = "quit";
/// The app menu's Settings… shortcut, macOS's own for an app's settings.
const SETTINGS_SHORTCUT: &str = "CmdOrCtrl+,";
/// Black on clear at 36 pixels, which macOS draws 18 points tall: a clock, as in the app's icon.
const ICON: Image<'static> = tauri::include_image!("icons/menu-bar.png");
/// The clock with a dot at its top right.
const ALERT_ICON: Image<'static> = tauri::include_image!("icons/menu-bar-alert.png");
/// The chats a section lists; a count stands for the rest, so a busy day keeps the menu short.
const SECTION_CHATS: usize = 8;
/// The characters of a chat's title the menu shows, so a long title doesn't widen the menu.
const TITLE_CHARS: usize = 48;
const SECTIONS: [(MenuBarSection, &str); 3] = [
    (MenuBarSection::NeedsYou, "Needs you"),
    (MenuBarSection::Running, "Running"),
    (MenuBarSection::Recent, "Recent"),
];

/// The icon while the window says to show it, and what it shows.
#[derive(Default)]
pub struct MenuBar {
    shown: Mutex<Option<Shown>>,
}

struct Shown {
    tray: TrayIcon,
    request: UpdateMenuBarRequest,
}

impl MenuBar {
    /// Shows `request` in the menu bar, or removes the icon when it says not to show it. An
    /// unchanged request changes nothing, so a menu the user has open stays as it is. Tauri runs this
    /// synchronous command on the main thread, where AppKit wants the icon added and dropped.
    pub fn update(&self, app: &AppHandle, request: UpdateMenuBarRequest) -> tauri::Result<()> {
        let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
        if !request.visible {
            if let Some(removed) = shown.take() {
                // Tauri keeps a copy of the icon too; the icon leaves the menu bar once both drop.
                drop(app.remove_tray_by_id(removed.tray.id()));
            }
            return Ok(());
        }
        if shown
            .as_ref()
            .is_some_and(|current| current.request == request)
        {
            return Ok(());
        }
        let menu = build_menu(app, &lines(&request))?;
        match shown.as_mut() {
            Some(current) => {
                current.tray.set_menu(Some(menu))?;
                if alert(&current.request) != alert(&request) {
                    // set_icon alone would draw the new image as a plain one, not a template.
                    current.tray.set_icon_templated(Some(icon(&request)))?;
                }
                current.tray.set_tooltip(Some(tooltip(&request)))?;
                current.request = request;
            }
            None => {
                let tray = TrayIconBuilder::with_id(TRAY_ID)
                    .icon_templated(icon(&request))
                    .tooltip(tooltip(&request))
                    .menu(&menu)
                    .build(app)?;
                *shown = Some(Shown { tray, request });
            }
        }
        Ok(())
    }
}

/// The View menu's Appearance items, in order.
const APPEARANCES: [(Appearance, &str); 3] = [
    (Appearance::System, "System"),
    (Appearance::Light, "Light"),
    (Appearance::Dark, "Dark"),
];

/// The app's menu bar: Tauri's default menus, with Settings… (⌘,) after About in the app menu, as
/// macOS apps place it, and Appearance (System, Light, Dark) first in the View menu. The window
/// checks the Appearance item it shows once it starts (`show_appearance`).
pub fn app_menu<R: tauri::Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    let menu = Menu::default(app)?;
    #[cfg(target_os = "macos")]
    for item in menu.items()? {
        if let MenuItemKind::Submenu(view) = item
            && view.text()? == "View"
        {
            let choices = APPEARANCES
                .iter()
                .map(|(choice, text)| {
                    tauri::menu::CheckMenuItem::with_id(
                        app,
                        appearance_id(*choice),
                        *text,
                        true,
                        false,
                        None::<&str>,
                    )
                })
                .collect::<tauri::Result<Vec<_>>>()?;
            let items: Vec<&dyn tauri::menu::IsMenuItem<R>> = choices
                .iter()
                .map(|item| item as &dyn tauri::menu::IsMenuItem<R>)
                .collect();
            let appearance = Submenu::with_items(app, "Appearance", true, &items)?;
            view.insert_items(&[&appearance, &PredefinedMenuItem::separator(app)?], 0)?;
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(MenuItemKind::Submenu(app_menu)) = menu.items()?.into_iter().next() {
        // After About and its separator.
        app_menu.insert_items(
            &[
                &MenuItem::with_id(
                    app,
                    settings_id(),
                    "Settings…",
                    true,
                    Some(SETTINGS_SHORTCUT),
                )?,
                &PredefinedMenuItem::separator(app)?,
            ],
            2,
        )?;
    }
    Ok(menu)
}

/// Checks the View menu's Appearance item for `choice` and clears the others: a click toggles the
/// item it lands on, and ⇧⌘L, Settings, and the palette choose without the menu.
pub fn show_appearance<R: tauri::Runtime>(
    app: &AppHandle<R>,
    choice: Appearance,
) -> tauri::Result<()> {
    let Some(menu) = app.menu() else {
        return Ok(());
    };
    let mut submenus: Vec<Submenu<R>> = menu
        .items()?
        .into_iter()
        .filter_map(|item| item.as_submenu().cloned())
        .collect();
    while let Some(submenu) = submenus.pop() {
        for item in submenu.items()? {
            match item {
                MenuItemKind::Submenu(inner) => submenus.push(inner),
                MenuItemKind::Check(check) => {
                    if let Some(Choice::Window(MenuBarCommand::Appearance { choice: its })) =
                        self::choice(&check.id().0)
                    {
                        check.set_checked(its == choice)?;
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// An Appearance item's ID, which `choice` reads as `Appearance`.
fn appearance_id(choice: Appearance) -> String {
    command_id(&MenuBarCommand::Appearance { choice })
}

/// The Settings… item's ID, which `choice` reads as `OpenSettings`.
fn settings_id() -> String {
    command_id(&MenuBarCommand::OpenSettings)
}

/// Carries out a click on the menu item `id`. Every menu's clicks arrive here, so an ID that is not
/// the menu bar extra's does nothing.
pub fn handle_menu_event(app: &AppHandle, id: &str) {
    match choice(id) {
        Some(Choice::Open) => show_window(app),
        Some(Choice::Quit) => app.exit(0),
        Some(Choice::Window(command)) => {
            // Pause, Resume, Start, and Poll now run without taking the user away from what they
            // do. The window hears them: it asks for the menu bar extra only once it listens for
            // its commands, and it always exists while the extra does, since closing it quits
            // Prompting Time. Tauri's emit succeeds also when nothing listens, so its result
            // cannot tell.
            let _ = app.emit(MENU_BAR_EVENT, &command);
            if !matches!(command, MenuBarCommand::Agent { .. }) {
                show_window(app);
            }
        }
        None => {}
    }
}

/// One line of the menu.
#[derive(Debug, Eq, PartialEq)]
enum Line {
    Item {
        id: String,
        text: String,
        enabled: bool,
    },
    Separator,
}

/// What a click on a menu item does.
#[derive(Debug, Eq, PartialEq)]
enum Choice {
    Open,
    Quit,
    Window(MenuBarCommand),
}

/// The menu for `request`. First Needs you, Running, and Recent, each with its inert heading and
/// its chats, which open them, in the window's order, and a count of those it leaves out; Needs you
/// ends with how many items need you, which opens the first, or says "Nothing needs you" alone. Then
/// for each agent: its title, which opens its screen; its status words, which are inert; and its
/// row's buttons. Then Open Prompting Time and Quit.
fn lines(request: &UpdateMenuBarRequest) -> Vec<Line> {
    let item = |id: String, text: &str, enabled: bool| Line::Item {
        id,
        text: menu_text(text),
        enabled,
    };
    let mut lines = Vec::new();
    if waiting_chats(request) == 0 && request.needs_you == 0 {
        lines.push(item(
            command_id(&MenuBarCommand::OpenNeedsYou),
            "Nothing needs you",
            false,
        ));
        lines.push(Line::Separator);
    }
    for (section, heading) in SECTIONS {
        let chats: Vec<_> = request
            .chats
            .iter()
            .filter(|chat| chat.section == section)
            .collect();
        let items = section == MenuBarSection::NeedsYou && request.needs_you > 0;
        if chats.is_empty() && !items {
            continue;
        }
        lines.push(item(format!("heading:{heading}"), heading, false));
        for chat in chats.iter().take(SECTION_CHATS) {
            lines.push(item(
                command_id(&MenuBarCommand::OpenChat {
                    id: chat.id.clone(),
                }),
                &chat_text(chat),
                true,
            ));
        }
        if chats.len() > SECTION_CHATS {
            let more = format!("{} more", chats.len() - SECTION_CHATS);
            lines.push(item(format!("more:{heading}"), &more, false));
        }
        if items {
            let count = match request.needs_you {
                1 => "1 item needs you".to_owned(),
                count => format!("{count} items need you"),
            };
            lines.push(item(
                command_id(&MenuBarCommand::OpenNeedsYou),
                &count,
                true,
            ));
        }
        lines.push(Line::Separator);
    }
    for agent in &request.agents {
        lines.push(item(
            command_id(&MenuBarCommand::OpenAgent {
                plugin: agent.plugin.clone(),
            }),
            &agent.title,
            true,
        ));
        lines.push(item(
            format!("status:{}", agent.plugin),
            &agent.status,
            false,
        ));
        for control in &agent.controls {
            lines.push(item(
                command_id(&MenuBarCommand::Agent {
                    plugin: agent.plugin.clone(),
                    action: control.action,
                }),
                &control.label,
                control.enabled,
            ));
        }
        lines.push(Line::Separator);
    }
    lines.push(item(OPEN_ID.to_owned(), "Open Prompting Time", true));
    lines.push(item(QUIT_ID.to_owned(), "Quit Prompting Time", true));
    lines
}

/// The chat's title, cut short when long, "(cloud)" for a cloud task or "(cloud, offline)" while
/// the cloud doesn't answer, and its status words.
fn chat_text(chat: &MenuBarChat) -> String {
    let title = if chat.title.chars().count() > TITLE_CHARS {
        let kept: String = chat.title.chars().take(TITLE_CHARS - 1).collect();
        format!("{}…", kept.trim_end())
    } else {
        chat.title.clone()
    };
    let cloud = match (chat.cloud, chat.offline) {
        (true, true) => " (cloud, offline)",
        (true, false) => " (cloud)",
        (false, _) => "",
    };
    format!("{title}{cloud} · {}", chat.state)
}

fn waiting_chats(request: &UpdateMenuBarRequest) -> usize {
    request
        .chats
        .iter()
        .filter(|chat| chat.section == MenuBarSection::NeedsYou)
        .count()
}

/// A command's menu item ID is the command as JSON, so a click reads it back whole.
fn command_id(command: &MenuBarCommand) -> String {
    serde_json::to_string(command).expect("a menu bar command serializes")
}

fn choice(id: &str) -> Option<Choice> {
    match id {
        OPEN_ID => Some(Choice::Open),
        QUIT_ID => Some(Choice::Quit),
        _ => serde_json::from_str(id).ok().map(Choice::Window),
    }
}

/// AppKit menus drop a single "&", which marks a Windows shortcut letter, and show "&&" as "&".
fn menu_text(text: &str) -> String {
    text.replace('&', "&&")
}

fn alert(request: &UpdateMenuBarRequest) -> bool {
    waiting_chats(request) > 0 || request.agents.iter().any(|agent| agent.alert)
}

fn icon(request: &UpdateMenuBarRequest) -> Image<'static> {
    if alert(request) { ALERT_ICON } else { ICON }
}

/// "Prompting Time", how many chats wait on you, then each agent and its status words, each on a
/// line of its own.
fn tooltip(request: &UpdateMenuBarRequest) -> String {
    let waiting = match waiting_chats(request) {
        0 => None,
        1 => Some("1 chat needs you".to_owned()),
        count => Some(format!("{count} chats need you")),
    };
    std::iter::once("Prompting Time".to_owned())
        .chain(waiting)
        .chain(
            request
                .agents
                .iter()
                .map(|agent| format!("{}: {}", agent.title, agent.status)),
        )
        .collect::<Vec<_>>()
        .join("\n")
}

fn build_menu(app: &AppHandle, lines: &[Line]) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::new(app)?;
    for line in lines {
        match line {
            Line::Item { id, text, enabled } => {
                menu.append(&MenuItem::with_id(
                    app,
                    id.as_str(),
                    text,
                    *enabled,
                    None::<&str>,
                )?)?;
            }
            Line::Separator => menu.append(&PredefinedMenuItem::separator(app)?)?,
        }
    }
    Ok(menu)
}

/// Brings the window forward, also when the app is hidden or the window minimized.
fn show_window(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    let _ = app.show();
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{MenuBarAction, MenuBarAgent, MenuBarControl};
    use MenuBarSection::{NeedsYou, Recent, Running};

    fn control(action: MenuBarAction, label: &str, enabled: bool) -> MenuBarControl {
        MenuBarControl {
            action,
            label: label.to_owned(),
            enabled,
        }
    }

    fn agent(status: &str) -> MenuBarAgent {
        MenuBarAgent {
            plugin: "wooper".to_owned(),
            title: "Wooper".to_owned(),
            status: status.to_owned(),
            alert: false,
            controls: vec![
                control(MenuBarAction::Pause, "Pause", true),
                control(MenuBarAction::Poll, "Poll now", true),
            ],
        }
    }

    fn request(agents: Vec<MenuBarAgent>, needs_you: u32) -> UpdateMenuBarRequest {
        UpdateMenuBarRequest {
            visible: true,
            chats: Vec::new(),
            agents,
            needs_you,
        }
    }

    fn chat(id: &str, state: &str, section: MenuBarSection) -> MenuBarChat {
        MenuBarChat {
            id: id.to_owned(),
            title: format!("Chat {id}"),
            state: state.to_owned(),
            section,
            cloud: false,
            offline: false,
        }
    }

    fn with_chats(chats: Vec<MenuBarChat>, needs_you: u32) -> UpdateMenuBarRequest {
        UpdateMenuBarRequest {
            chats,
            ..request(Vec::new(), needs_you)
        }
    }

    /// Each line as the menu shows it: "-" for a separator, and an item's text with "(off)" when
    /// it is disabled.
    fn texts(lines: &[Line]) -> Vec<String> {
        lines
            .iter()
            .map(|line| match line {
                Line::Separator => "-".to_owned(),
                Line::Item { text, enabled, .. } => {
                    format!("{text}{}", if *enabled { "" } else { " (off)" })
                }
            })
            .collect()
    }

    fn choice_of(lines: &[Line], text: &str) -> Option<Choice> {
        lines.iter().find_map(|line| match line {
            Line::Item {
                id, text: shown, ..
            } if shown == text => choice(id),
            _ => None,
        })
    }

    #[test]
    fn the_menu_lists_what_needs_you_then_each_agent_with_its_status_and_buttons_open_and_quit() {
        let lines = lines(&request(vec![agent("Running · next poll 3:45 PM")], 3));
        assert_eq!(
            texts(&lines),
            [
                "Needs you (off)",
                "3 items need you",
                "-",
                "Wooper",
                "Running · next poll 3:45 PM (off)",
                "Pause",
                "Poll now",
                "-",
                "Open Prompting Time",
                "Quit Prompting Time",
            ]
        );
        assert_eq!(
            choice_of(&lines, "Pause"),
            Some(Choice::Window(MenuBarCommand::Agent {
                plugin: "wooper".to_owned(),
                action: MenuBarAction::Pause,
            }))
        );
        assert_eq!(
            choice_of(&lines, "Poll now"),
            Some(Choice::Window(MenuBarCommand::Agent {
                plugin: "wooper".to_owned(),
                action: MenuBarAction::Poll,
            }))
        );
        assert_eq!(
            choice_of(&lines, "Wooper"),
            Some(Choice::Window(MenuBarCommand::OpenAgent {
                plugin: "wooper".to_owned()
            }))
        );
        assert_eq!(
            choice_of(&lines, "3 items need you"),
            Some(Choice::Window(MenuBarCommand::OpenNeedsYou))
        );
        assert_eq!(choice_of(&lines, "Open Prompting Time"), Some(Choice::Open));
        assert_eq!(choice_of(&lines, "Quit Prompting Time"), Some(Choice::Quit));
    }

    #[test]
    fn the_buttons_follow_the_row_and_the_count_reads_as_a_sentence() {
        let paused = MenuBarAgent {
            controls: vec![
                control(MenuBarAction::Resume, "Resume", true),
                control(MenuBarAction::Poll, "Poll now", true),
            ],
            ..agent("Paused")
        };
        let polling = MenuBarAgent {
            controls: vec![
                control(MenuBarAction::Pause, "Pause", false),
                control(MenuBarAction::Poll, "Polling…", false),
            ],
            ..agent("Polling now")
        };
        let stopped = MenuBarAgent {
            controls: vec![
                control(MenuBarAction::Start, "Start", true),
                control(MenuBarAction::Poll, "Poll now", false),
            ],
            ..agent("Stopped")
        };
        let without_actions = MenuBarAgent {
            controls: Vec::new(),
            ..agent("Running")
        };
        assert_eq!(
            texts(&lines(&request(vec![paused], 1)))[..7],
            [
                "Needs you (off)",
                "1 item needs you",
                "-",
                "Wooper",
                "Paused (off)",
                "Resume",
                "Poll now",
            ]
        );
        assert_eq!(
            texts(&lines(&request(vec![polling], 0)))[..6],
            [
                "Nothing needs you (off)",
                "-",
                "Wooper",
                "Polling now (off)",
                "Pause (off)",
                "Polling… (off)",
            ]
        );
        assert_eq!(
            texts(&lines(&request(vec![stopped], 0)))[4..6],
            ["Start", "Poll now (off)"]
        );
        assert_eq!(
            texts(&lines(&request(vec![without_actions], 0)))[..5],
            [
                "Nothing needs you (off)",
                "-",
                "Wooper",
                "Running (off)",
                "-"
            ]
        );
    }

    #[test]
    fn an_agent_in_trouble_marks_the_icon() {
        let blocked = MenuBarAgent {
            status: "Can't review · Docker & gh aren't ready".to_owned(),
            alert: true,
            ..agent("")
        };
        let request = request(vec![blocked.clone()], 0);
        let lines = lines(&request);
        // AppKit shows "&&" as one "&".
        assert_eq!(
            texts(&lines)[3],
            "Can't review · Docker && gh aren't ready (off)"
        );
        assert!(alert(&request));
        // One agent in trouble is enough for the dot.
        assert!(alert(&self::request(vec![agent("Running"), blocked], 0)));
        assert!(!alert(&self::request(vec![agent("Running")], 0)));
        assert_eq!(
            tooltip(&request),
            "Prompting Time\nWooper: Can't review · Docker & gh aren't ready"
        );
    }

    #[test]
    fn each_agent_has_its_own_block_and_every_enabled_item_does_something() {
        let other = MenuBarAgent {
            plugin: "second-agent".to_owned(),
            title: "Second agent".to_owned(),
            ..agent("Stopped")
        };
        let lines = lines(&request(vec![agent("Running"), other], 2));
        assert_eq!(
            texts(&lines)[3..13],
            [
                "Wooper",
                "Running (off)",
                "Pause",
                "Poll now",
                "-",
                "Second agent",
                "Stopped (off)",
                "Pause",
                "Poll now",
                "-",
            ]
        );
        let pauses: Vec<_> = lines
            .iter()
            .filter_map(|line| match line {
                Line::Item { id, text, .. } if text == "Pause" => choice(id),
                _ => None,
            })
            .collect();
        assert_eq!(
            pauses,
            [
                Choice::Window(MenuBarCommand::Agent {
                    plugin: "wooper".to_owned(),
                    action: MenuBarAction::Pause
                }),
                Choice::Window(MenuBarCommand::Agent {
                    plugin: "second-agent".to_owned(),
                    action: MenuBarAction::Pause
                }),
            ]
        );
        for line in &lines {
            if let Line::Item {
                id,
                text,
                enabled: true,
            } = line
            {
                assert!(choice(id).is_some(), "{text} does nothing");
            }
        }
    }

    #[test]
    fn chats_show_under_needs_you_running_and_recent_and_open_when_chosen() {
        let cloud = MenuBarChat {
            title: "Deploy & verify".to_owned(),
            cloud: true,
            ..chat("b", "waiting for you", NeedsYou)
        };
        // The menu keeps its sections' order and the window's order inside each, whatever the order sent.
        let request = with_chats(
            vec![
                chat("r", "completed", Recent),
                chat("w", "working", Running),
                chat("a", "waiting for you", NeedsYou),
                cloud,
                chat("q", "queued", Running),
            ],
            2,
        );
        let lines = lines(&request);
        assert_eq!(
            texts(&lines),
            [
                "Needs you (off)",
                "Chat a · waiting for you",
                "Deploy && verify (cloud) · waiting for you",
                "2 items need you",
                "-",
                "Running (off)",
                "Chat w · working",
                "Chat q · queued",
                "-",
                "Recent (off)",
                "Chat r · completed",
                "-",
                "Open Prompting Time",
                "Quit Prompting Time",
            ]
        );
        assert_eq!(
            choice_of(&lines, "Deploy && verify (cloud) · waiting for you"),
            Some(Choice::Window(MenuBarCommand::OpenChat {
                id: "b".to_owned()
            }))
        );
        assert_eq!(
            choice_of(&lines, "Chat r · completed"),
            Some(Choice::Window(MenuBarCommand::OpenChat {
                id: "r".to_owned()
            }))
        );
        assert_eq!(tooltip(&request), "Prompting Time\n2 chats need you");
    }

    #[test]
    fn a_cloud_chat_while_the_cloud_is_unreachable_says_so_and_still_opens() {
        let offline = MenuBarChat {
            cloud: true,
            offline: true,
            ..chat("c", "completed", Recent)
        };
        let lines = lines(&with_chats(vec![offline], 0));
        assert_eq!(
            texts(&lines)[2..4],
            ["Recent (off)", "Chat c (cloud, offline) · completed"]
        );
        assert_eq!(
            choice_of(&lines, "Chat c (cloud, offline) · completed"),
            Some(Choice::Window(MenuBarCommand::OpenChat {
                id: "c".to_owned()
            }))
        );
    }

    #[test]
    fn a_chat_waiting_on_you_marks_the_icon_and_replaces_nothing_needs_you() {
        let waiting = with_chats(vec![chat("a", "waiting for you", NeedsYou)], 0);
        assert!(alert(&waiting));
        assert_eq!(
            texts(&lines(&waiting))[..3],
            ["Needs you (off)", "Chat a · waiting for you", "-"]
        );
        assert_eq!(tooltip(&waiting), "Prompting Time\n1 chat needs you");
        // Running and recent chats, and items under Needs you, leave the icon plain.
        let calm = with_chats(
            vec![chat("w", "working", Running), chat("r", "failed", Recent)],
            4,
        );
        assert!(!alert(&calm));
        assert_eq!(tooltip(&calm), "Prompting Time");
        assert_eq!(
            texts(&lines(&calm))[..3],
            ["Needs you (off)", "4 items need you", "-"]
        );
    }

    #[test]
    fn a_long_section_and_a_long_title_are_cut_short() {
        let mut chats: Vec<_> = (0..SECTION_CHATS + 3)
            .map(|index| chat(&index.to_string(), "working", Running))
            .collect();
        chats[0].title = "A title much longer than the menu should be wide, by far".to_owned();
        let lines = lines(&with_chats(chats, 0));
        let texts = texts(&lines);
        let running = texts
            .iter()
            .position(|text| text == "Running (off)")
            .unwrap();
        assert_eq!(
            texts[running + 1],
            "A title much longer than the menu should be wid… · working"
        );
        assert_eq!(texts[running + SECTION_CHATS], "Chat 7 · working");
        assert_eq!(texts[running + SECTION_CHATS + 1], "3 more (off)");
        assert_eq!(texts[running + SECTION_CHATS + 2], "-");
        // A title just at the limit stays whole.
        let whole = MenuBarChat {
            title: "x".repeat(TITLE_CHARS),
            ..chat("x", "ready", Recent)
        };
        assert_eq!(
            chat_text(&whole),
            format!("{} · ready", "x".repeat(TITLE_CHARS))
        );
    }

    #[test]
    fn the_app_menus_settings_item_opens_the_settings_screen() {
        assert_eq!(SETTINGS_SHORTCUT, "CmdOrCtrl+,");
        assert_eq!(
            choice(&settings_id()),
            Some(Choice::Window(MenuBarCommand::OpenSettings))
        );
        assert_eq!(
            serde_json::to_value(MenuBarCommand::OpenSettings).unwrap(),
            serde_json::json!({ "kind": "openSettings" })
        );
    }

    #[test]
    fn the_view_menus_appearance_items_choose_it() {
        assert_eq!(
            APPEARANCES.map(|(_, text)| text),
            ["System", "Light", "Dark"]
        );
        for (appearance, _) in APPEARANCES {
            assert_eq!(
                choice(&appearance_id(appearance)),
                Some(Choice::Window(MenuBarCommand::Appearance {
                    choice: appearance
                }))
            );
        }
        assert_eq!(
            serde_json::to_value(MenuBarCommand::Appearance {
                choice: Appearance::Dark
            })
            .unwrap(),
            serde_json::json!({ "kind": "appearance", "choice": "dark" })
        );
    }

    #[test]
    fn other_menus_ids_do_nothing() {
        for id in ["", "status:wooper", "close", "{\"kind\":\"agent\"}", "null"] {
            assert_eq!(choice(id), None, "{id}");
        }
    }

    #[test]
    fn commands_reach_the_window_in_its_format() {
        assert_eq!(
            serde_json::to_value(MenuBarCommand::Agent {
                plugin: "wooper".to_owned(),
                action: MenuBarAction::Poll,
            })
            .unwrap(),
            serde_json::json!({ "kind": "agent", "plugin": "wooper", "action": "poll" })
        );
        assert_eq!(
            serde_json::to_value(MenuBarCommand::OpenNeedsYou).unwrap(),
            serde_json::json!({ "kind": "openNeedsYou" })
        );
        assert_eq!(
            serde_json::to_value(MenuBarCommand::OpenChat {
                id: "c1".to_owned()
            })
            .unwrap(),
            serde_json::json!({ "kind": "openChat", "id": "c1" })
        );
        let request: UpdateMenuBarRequest = serde_json::from_value(serde_json::json!({
            "visible": true,
            "needsYou": 2,
            "chats": [{ "id": "c1", "title": "Auth refactor", "state": "working", "section": "running", "cloud": true, "offline": false }],
            "agents": [{
                "plugin": "wooper", "title": "Wooper", "status": "Paused", "alert": false,
                "controls": [{ "action": "resume", "label": "Resume", "enabled": true }],
            }],
        }))
        .unwrap();
        assert_eq!(request.needs_you, 2);
        assert_eq!(request.chats[0].section, Running);
        assert_eq!(request.agents[0].controls[0].action, MenuBarAction::Resume);
    }

    #[test]
    fn the_icons_are_templates_and_only_the_alert_has_the_dot() {
        for image in [&ICON, &ALERT_ICON] {
            assert_eq!((image.width(), image.height()), (36, 36));
            // A template's color is ignored; macOS draws its alpha in the menu bar's color.
            assert!(image.rgba().chunks(4).all(|pixel| pixel[..3] == [0, 0, 0]));
        }
        let alpha = |image: &Image<'_>, x: usize, y: usize| image.rgba()[(y * 36 + x) * 4 + 3];
        // The dot's center, top right.
        assert_eq!(alpha(&ALERT_ICON, 30, 6), 255);
        assert_eq!(alpha(&ICON, 30, 6), 0);
    }
}
