use std::collections::HashMap;
use std::sync::OnceLock;

const FILE: &str = include_str!("../copy.con");

macro_rules! texts {
    ($($key:ident),* $(,)?) => {
        /// A line of `copy.con`, the interface text the maintainers write.
        #[allow(non_camel_case_types)]
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub enum Text {
            $($key),*
        }

        impl Text {
            #[cfg(test)]
            const ALL: &[Text] = &[$(Text::$key),*];

            fn key(self) -> &'static str {
                match self {
                    $(Text::$key => stringify!($key)),*
                }
            }
        }
    };
}

texts! {
    settings,
    close_settings,
    settings_controls,
    settings_movement,
    settings_general,
    settings_vr,
    settings_ai,
    turn_chat_on,
    external_mcp,
    menu_enter_vr,
    menu_leave_vr,
    restart_in_vr,
    restart_on_desktop,
    change_key,
    add_key,
    press_key,
    press_key_or_remove,
    keys_for_moving,
    walk_forward,
    walk_back,
    walk_left,
    walk_right,
    jump,
    fly_up,
    fly_down,
    look_speed,
    keys_for_browsing,
    go_to_address,
    fixed_keys,
    open_the_menu,
    next_control,
    press_control,
    right_click_menu,
    key_taken,
    how_you_move,
    move_walk,
    move_teleport,
    move_both,
    how_you_turn,
    turn_in_steps,
    turn_smoothly,
    vr_buttons,
    vr_walk,
    vr_turn,
    vr_teleport,
    what_enter_does,
    window_modes,
    teleporting_locked,
    flying_locked,
    reload_failed,
    opened_in_doorway,
    drop_places,
    reset_page,
    reset_page_sure,
    settings_not_saved,
    headset_connected,
    recenter,
    empty_address,
    address_without_host,
    bad_port,
    above_root,
    bad_path_part,
    file_outside_place,
    file_not_found,
    manifest_not_text,
    not_a_place,
    unknown_manifest_version,
    duplicate_portal_name,
    bad_portal_size,
    bad_load_distance,
    bad_movement,
    bad_part_name,
    scene_and_ui,
    no_scene_or_ui,
    no_spawn,
    bad_spawn,
    unknown_spawn_portal,
    field_needs_scene,
    page_not_text,
    element_misplaced,
    duplicate_element_id,
    unknown_element,
    component_without_script,
    component_holds_itself,
    component_in_default,
    too_many_components,
    too_many_elements,
    nested_too_deep,
    scene_without_scene,
    back,
    forward,
    home,
    reload,
    stop_loading,
    why_failed,
    stop_flying,
    stop_noclip,
    minimize_window,
    maximize_window,
    close_window,
    fullscreen,
    leave_fullscreen,
    immersive_mode,
    browser_mode,
    menu,
    menu_hint,
    back_to_place,
    menu_portal_mode,
    quit,
    load_failed,
    try_again,
    no_room,
    go_there,
    open_portal,
    portals_or_go,
    add_bookmark,
    remove_bookmark,
    recent_places,
    bookmarks,
    all_bookmarks,
    all_history,
    remove_recent,
    bookmarks_title,
    no_bookmarks,
    delete_bookmark,
    bookmark_forward,
    bookmark_back,
    chat,
    chat_title,
    close_chat,
    hide_chat_box,
    new_chat,
    archived_chats,
    hide_chats,
    show_chats,
    expand_chat,
    shrink_chat,
    rename_chat,
    archive_chat,
    unarchive_chat,
    delete_chat,
    delete_chat_sure,
    chat_folder,
    default_chat_folder,
    default_chat_mode,
    chat_folder_missing,
    chat_folder_next,
    chat_folder_start,
    chat_work_here,
    chat_hint,
    send_message,
    stop_agent,
    copy_message,
    copy_code,
    asks_command,
    asks_file,
    asks_tool,
    asks_window,
    asks_address,
    send_answers,
    skip_question,
    own_answer,
    step_in_background,
    stop_task,
    task_stopped,
    task_failed,
    allow_once,
    allow_always,
    deny_once,
    deny_always,
    agent_works,
    agent_acts,
    agent_done,
    agent_asks,
    agent_missing,
    agent_signed_out,
    install_note,
    install,
    install_progress,
    install_unpacking,
    install_failed,
    sign_in_note,
    sign_in_plan,
    sign_in_console,
    sign_in_waits,
    sign_in_cancel,
    account,
    sign_out,
    context_used,
    usage_used,
    sign_in_failed,
    sign_in_remote,
    agent_failed,
    agent_ended,
    port_too_large,
    vr_unavailable,
    unknown_argument,
    open_without_address,
    mcp_listen_failed,
    mcp_replaced,
    mcp_timed_out,
    mcp_no_view,
    mcp_minimized,
    mcp_closed,
    mcp_headset,
    mcp_no_scene,
    mcp_move_nowhere,
    mcp_walk_where,
    mcp_bad_position,
    mcp_no_portal,
    mcp_locked,
    mcp_no_text_input,
    mcp_own_ui,
    mcp_new_site,
    mcp_no_portals_here,
    mcp_no_room,
    mcp_refused,
    bridge_start_failed,
    bridge_no_client,
    bridge_send_failed,
    bridge_timed_out,
    bridge_bad_answer,
}

impl Text {
    pub fn get(self) -> &'static str {
        &copy()[self.key()]
    }

    /// The text with each `{name}` slot filled with its value.
    pub fn fill(self, slots: &[(&str, &dyn std::fmt::Display)]) -> String {
        slots
            .iter()
            .fold(self.get().to_string(), |text, (name, value)| {
                text.replace(&format!("{{{name}}}"), &value.to_string())
            })
    }
}

fn copy() -> &'static HashMap<String, String> {
    static COPY: OnceLock<HashMap<String, String>> = OnceLock::new();
    COPY.get_or_init(|| {
        check_serde::from_str_unchecked("copy.con", FILE)
            .unwrap_or_else(|e| panic!("copy.con doesn't read as text by key: {e}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_text_has_copy_and_no_copy_is_unused_or_repeated() {
        let keys: Vec<&str> = FILE
            .lines()
            .filter_map(|line| line.split_once(" = ").map(|(key, _)| key))
            .collect();
        assert_eq!(keys.len(), copy().len(), "a key is written twice");
        for text in Text::ALL {
            assert!(!text.get().is_empty(), "{text:?} is empty");
        }
        for key in keys {
            assert!(Text::ALL.iter().any(|t| t.key() == key), "{key} is unused");
        }
    }
}
