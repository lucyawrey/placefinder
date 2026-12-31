//! The person's Claude account, on the settings' AI Chat page.

use bevy::prelude::*;
use place::Text;
use ui::{Event, EventKind, UiRoot};

use super::{Agent, Panel, claude};
use crate::nav::{change, find};
use crate::settings_screen::SettingsScreen;
use crate::sheets::{OpenSheet, Sheet};

pub fn act(
    mut events: MessageReader<Event>,
    settings: Single<(Entity, &UiRoot), With<SettingsScreen>>,
    mut panel: Single<&mut Panel>,
    agent: Res<Agent>,
    sheet: Res<OpenSheet>,
    mut open: Local<bool>,
) {
    let was = std::mem::replace(&mut *open, sheet.is(Sheet::Settings));
    if *open && !was {
        panel.sign_in.check(agent.auth);
    }
    let (root, ui) = *settings;
    for event in events.read() {
        if event.root != root || event.kind != EventKind::Activate {
            continue;
        }
        match ui.tree.element(event.element).id.as_str() {
            "account_plan" => panel.sign_in.start(agent.auth, "--claudeai"),
            "account_console" => panel.sign_in.start(agent.auth, "--console"),
            "account_cancel" => panel.sign_in.cancel(),
            "account_leave" => panel.sign_in.leave(agent.auth),
            _ => {}
        }
    }
}

pub fn show(settings: Single<&mut UiRoot, With<SettingsScreen>>, panel: Single<&Panel>) {
    let tree = &mut settings.into_inner().tree;
    let sign_in = &panel.sign_in;
    let (out, waits) = (sign_in.needed(), sign_in.waits());
    let remote = claude::is_remote();
    let busy = panel.talks.iter().any(|talk| talk.working || talk.loading);
    let note = match () {
        _ if waits => Text::sign_in_waits.get(),
        _ if out && remote => Text::sign_in_remote.get(),
        _ if sign_in.failed => Text::sign_in_failed.get(),
        _ => sign_in.account.as_deref().unwrap_or_default(),
    };
    let mut set = |id: &str, to: &dyn Fn(&mut ui::Element)| {
        let id = find(tree, id);
        change(tree, id, to);
    };
    set("account", &|e| {
        e.hidden = !out && !waits && !sign_in.signed_in()
    });
    set("account_note", &|e| {
        (e.text, e.hidden) = (note.into(), note.is_empty());
    });
    set("account_plan", &|e| e.hidden = !out || waits || remote);
    set("account_console", &|e| e.hidden = !out || waits || remote);
    set("account_cancel", &|e| e.hidden = !waits);
    set("account_leave", &|e| {
        // Signing out ends every conversation's agent.
        (e.hidden, e.disabled) = (!sign_in.signed_in() || waits, busy);
    });
}
