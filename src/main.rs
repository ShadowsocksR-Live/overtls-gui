#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// Represents a set of menu IDs.
#[derive(strum::EnumIter, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MenuId {
    Settings = 1001,
    ScanQrCode = 1002,
    ImportNodeFile = 1003,
    New = 1004,
    RunNode = 1005,
    Tun2proxy = 1006,
    SystemProxy = 1007,
    Open = 1008,
    Quit = 1009,
    ViewDetails = 3001,
    ExportNode = 3002,
    ShowQrCode = 3003,
    Delete = 3004,
    Copy = 3005,
    Paste = 3006,
    Subscribe = 3501,
    EditSubscription = 3502,
    DeleteSubscription = 3503,
    RefreshSubscriptions = 3504,
    AutoRefreshSubscriptions = 3505,
    About = 4001,
}

impl From<MenuId> for i32 {
    fn from(id: MenuId) -> i32 {
        id as i32
    }
}

impl TryFrom<i32> for MenuId {
    type Error = std::io::Error;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            x if x == MenuId::Settings as i32 => Ok(MenuId::Settings),
            x if x == MenuId::ScanQrCode as i32 => Ok(MenuId::ScanQrCode),
            x if x == MenuId::ImportNodeFile as i32 => Ok(MenuId::ImportNodeFile),
            x if x == MenuId::New as i32 => Ok(MenuId::New),
            x if x == MenuId::Subscribe as i32 => Ok(MenuId::Subscribe),
            x if x == MenuId::EditSubscription as i32 => Ok(MenuId::EditSubscription),
            x if x == MenuId::DeleteSubscription as i32 => Ok(MenuId::DeleteSubscription),
            x if x == MenuId::RefreshSubscriptions as i32 => Ok(MenuId::RefreshSubscriptions),
            x if x == MenuId::AutoRefreshSubscriptions as i32 => Ok(MenuId::AutoRefreshSubscriptions),
            x if x == MenuId::RunNode as i32 => Ok(MenuId::RunNode),
            x if x == MenuId::Tun2proxy as i32 => Ok(MenuId::Tun2proxy),
            x if x == MenuId::SystemProxy as i32 => Ok(MenuId::SystemProxy),
            x if x == MenuId::Open as i32 => Ok(MenuId::Open),
            x if x == MenuId::Quit as i32 => Ok(MenuId::Quit),
            x if x == MenuId::ViewDetails as i32 => Ok(MenuId::ViewDetails),
            x if x == MenuId::ExportNode as i32 => Ok(MenuId::ExportNode),
            x if x == MenuId::ShowQrCode as i32 => Ok(MenuId::ShowQrCode),
            x if x == MenuId::Delete as i32 => Ok(MenuId::Delete),
            x if x == MenuId::Copy as i32 => Ok(MenuId::Copy),
            x if x == MenuId::Paste as i32 => Ok(MenuId::Paste),
            x if x == MenuId::About as i32 => Ok(MenuId::About),
            _ => Err(std::io::Error::from(std::io::ErrorKind::InvalidInput)),
        }
    }
}

mod about_dlg;
mod core;
mod dataview;
mod details_dlg;
mod logger;
mod logview;
mod menu_actions;
mod model;
mod selection_ctx;
mod settings;
mod settings_dlg;
mod show_qrcode_dlg;
mod subscription_refresh;
mod util;

// single-instance helper logic extracted to its own module
mod single_instance;

use model::{ServerList, create_server_tree_model};
pub(crate) use settings::ServerNode;
use settings::{
    AppSettingsRef, MAIN_ICON, OVERTLS_ICON, PROXY_ICON, SETTINGS_ICON, TUN2PROXY_ICON, WindowConfig, create_bitmap_from_memory,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use subscription_refresh::{apply_refresh_result, is_refresh_in_progress, refresh_subscriptions};
use wxdragon::prelude::*;

fn install_rustls_crypto_provider() {
    // Rustls needs an explicit process-wide crypto provider because this build pulls in multiple backends.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

const LOG_QUEUE_LIMIT: usize = 4096;
const LOG_BATCH_LIMIT: usize = 256;

fn trim_log_queue(queue: &mut Vec<(log::Level, String, String)>, max_len: usize) {
    if queue.len() <= max_len {
        return;
    }

    let drop_count = queue.len().saturating_sub(max_len);
    queue.drain(..drop_count);
}

fn main() -> std::io::Result<()> {
    // #[cfg(debug_assertions)]
    // env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("trace")).init();

    install_rustls_crypto_provider();

    let cfg = Arc::new(Mutex::new(settings::load_settings()));

    if cfg.lock().unwrap().run_as_admin.unwrap_or_default() && !run_as::is_elevated() {
        let status = restart_as_admin()?;
        std::process::exit(status.code().unwrap_or_default());
    }

    // --- single-instance detection / activation -----------------------------
    let activation_port = cfg
        .lock()
        .unwrap()
        .single_instance_port
        .unwrap_or(crate::single_instance::DEFAULT_SINGLE_INSTANCE_LISTEN_PORT);
    let Ok(activation_listener) = crate::single_instance::acquire(activation_port) else {
        // an Err return signals that another instance was present and already
        // notified; just exit quietly.
        return Ok(());
    };

    let logging_settings = cfg.lock().unwrap().logging.clone().unwrap_or_default();
    let (tx, logging_rx) = std::sync::mpsc::channel();
    if let Err(e) = log::set_boxed_logger(Box::new(logging_settings.create_logger(tx))) {
        log::warn!("Failed to set logger: {e}");
    }
    // Note: No longer use log::set_max_level, as it is now controlled by the Logger internally
    log::set_max_level(log::LevelFilter::Trace);

    let log_queue: Arc<Mutex<Vec<(log::Level, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let log_queue_thread = log_queue.clone();
    let shutting_down = Arc::new(AtomicBool::new(false));
    std::thread::spawn(move || {
        for msg in logging_rx {
            let mut queue = log_queue_thread.lock().unwrap();
            trim_log_queue(&mut queue, LOG_QUEUE_LIMIT.saturating_sub(1));
            queue.push(msg);
        }
    });

    if let Err(e) = wxdragon::main({
        let cfg = cfg.clone();
        let activation_listener = activation_listener;
        let shutting_down = shutting_down.clone();
        let log_queue = log_queue.clone();
        move |app| {
            on_wxdragon_init(app, cfg, activation_listener, shutting_down, log_queue);
        }
    }) {
        log::error!("Failed in wxDragon main loop: {e}");
    }

    // Save settings on exit
    settings::save_settings(&cfg.lock().unwrap());
    Ok(())
}

fn on_wxdragon_init(
    app: App,
    cfg: AppSettingsRef,
    activation_listener: Option<std::net::TcpListener>,
    shutting_down: Arc<AtomicBool>,
    log_queue: Arc<Mutex<Vec<(log::Level, String, String)>>>,
) {
    let cfg_clone = cfg.clone();
    let shutting_down_for_ui = shutting_down.clone();
    let ui_timer_holder: Rc<RefCell<Option<Timer<Frame>>>> = Rc::new(RefCell::new(None));

    // Build model once from settings.servers
    let nodes = cfg_clone.lock().unwrap().servers.clone();

    let nodes = nodes.unwrap_or_default().into_iter().map(|n| Rc::new(RefCell::new(n))).collect();
    let data = Rc::new(RefCell::new(ServerList { nodes }));
    let model = create_server_tree_model(data);
    let (refresh_result_tx, refresh_result_rx) = std::sync::mpsc::channel();

    let win_cfg = cfg_clone.lock().unwrap().window.as_ref().cloned().unwrap_or_default();
    let log_view_height = win_cfg
        .log_view_height
        .and_then(|height| i32::try_from(height).ok())
        .filter(|height| *height > 0)
        .unwrap_or(200);

    let frame = Frame::builder()
        .with_title(settings::APP_TITLE)
        .with_position(win_cfg.get_point())
        .with_size(win_cfg.get_size())
        .build();

    // if we bound the activation port successfully earlier, start a
    // background thread to accept connections and send a simple signal over
    // a channel. the UI thread will poll the receiver via the shared UI
    // timer and perform the actual raise operation, which avoids moving the
    // `Frame` across thread boundaries.
    let activation_rx = activation_listener.map(crate::single_instance::spawn_activation_listener);

    let icon_bitmap = create_bitmap_from_memory(MAIN_ICON, Some((48, 48))).unwrap();
    frame.set_icon(&icon_bitmap);

    // --- Status Bar Setup ---
    let status_bar = StatusBar::builder(&frame)
        .with_fields_count(3)
        .with_status_widths(vec![-1, 150, 100])
        .add_initial_text(0, "Ready")
        .add_initial_text(1, "Center Field")
        .add_initial_text(2, "Right Field")
        .build();

    let status_bar_clone = status_bar;
    let cfg_for_refresh_ui = cfg_clone.clone();
    let model_for_refresh_ui = model.clone();
    let cfg_for_autosave = cfg_for_refresh_ui.clone();
    let model_for_autosave = model_for_refresh_ui.clone();
    let frame_for_refresh_ui = frame;
    let shutting_down_for_status = shutting_down_for_ui.clone();

    // --- ToolBar Setup ---
    // Use flat style to ensure separators are drawn visibly
    let tb_style = ToolBarStyle::Text | ToolBarStyle::Default | ToolBarStyle::Flat;
    // keep a handle so we can toggle state later when tools are clicked
    let toolbar_opt = frame.create_tool_bar(Some(tb_style), ID_ANY as i32);
    if let Some(toolbar) = &toolbar_opt {
        let icon_size = ArtProvider::get_native_dip_size_hint(ArtClient::Toolbar);

        if let Ok(bmp) = create_bitmap_from_memory(SETTINGS_ICON, Some((icon_size.width as u32, icon_size.height as u32))) {
            toolbar.add_tool(MenuId::Settings as Id, "Settings", &bmp, "Open Settings");
        }

        // toolbar.add_separator();
        let sep: StaticLine = StaticLine::builder(toolbar)
            .with_size(Size::new(1, icon_size.height + 8))
            .with_style(StaticLineStyle::Vertical)
            .build();
        sep.set_background_color(colours::gray::GRAY_600);
        sep.set_foreground_color(colours::gray::GRAY_600);
        toolbar.add_control(&sep);

        // OverTLS tool (toggle) OVERTLS_ICON
        if let Ok(bmp) = create_bitmap_from_memory(OVERTLS_ICON, Some((icon_size.width as u32, icon_size.height as u32))) {
            toolbar.add_check_tool(MenuId::RunNode as Id, "Run node", &bmp, "Start node client (SOCKS5)");
        }

        if let Ok(bmp) = create_bitmap_from_memory(PROXY_ICON, Some((icon_size.width as u32, icon_size.height as u32))) {
            toolbar.add_check_tool(MenuId::SystemProxy as Id, "System Proxy", &bmp, "Use OverTLS as the system proxy");
        }

        // Tun2Proxy tool (toggle)
        if let Ok(bmp) = create_bitmap_from_memory(TUN2PROXY_ICON, Some((icon_size.width as u32, icon_size.height as u32))) {
            toolbar.add_check_tool(MenuId::Tun2proxy as Id, "Tun2Proxy", &bmp, "Start Tun2Proxy");
        }

        toolbar.realize();
        // if the process is not elevated, tun2proxy cannot run; disable the tool
        if !run_as::is_elevated() {
            toolbar.enable_tool(MenuId::Tun2proxy as Id, false);
            toolbar.set_tool_short_help(MenuId::Tun2proxy as Id, "Requires administrator privileges");
        }

        // ensure initial button states match any existing services
        sync_toolbar(toolbar);
    }

    // Create popup menu for taskbar icon
    let mut tray_icon_menu = Menu::builder()
        .append_item(MenuId::Open.into(), "Open Application", "Open the main application window")
        .append_separator()
        .append_item(MenuId::Settings.into(), "Settings", "Open application settings")
        .append_item(MenuId::About.into(), "About", "About this application")
        .append_separator()
        .append_item(MenuId::Quit.into(), "Quit", "Quit the application")
        .build();
    let taskbar = TaskBarIcon::builder().with_icon_type(TaskBarIconType::CustomStatusItem).build();
    taskbar.set_popup_menu(&mut tray_icon_menu);
    let frame_taskbar = frame;
    let cfg_for_taskbar = cfg_clone.clone();
    taskbar.on_menu(move |event| {
        let menu_id = event.get_id();
        match menu_id {
            x if x == MenuId::Open as i32 => {
                log::info!("📂 Open Application clicked!");
                restore_main_window(&frame_taskbar);
            }
            x if x == MenuId::Settings as i32 => {
                log::info!("⚙️ Settings clicked!");
                settings_dlg::settings_dlg(&frame_taskbar, &cfg_for_taskbar);
            }
            x if x == MenuId::About as i32 => {
                log::info!("ℹ️ About clicked!");
                about_dlg::show_about_dialog(&frame_taskbar);
            }
            x if x == MenuId::Quit as i32 => {
                log::info!("🚪 Quit clicked!");
                frame_taskbar.close(true);
            }
            _ => {
                log::warn!("Unknown menu item clicked: {menu_id}");
            }
        }
    });

    #[cfg(any(target_os = "windows", target_os = "linux"))]
    taskbar.on_left_down(move |_event| {
        log::info!("Taskbar icon clicked, toggling main window visibility.");
        toggle_main_window_from_tray(&frame_taskbar);
    });

    let success = taskbar.set_icon(&icon_bitmap, "OverTLS server node manager");

    if success && taskbar.is_icon_installed() {
        log::info!("TaskBarIcon successfully installed in system tray.");
    } else {
        log::error!("Failed to set taskbar icon.");
    }

    // --- Menu Bar Setup ---
    // Main menu
    let main_menu = Menu::builder()
        .append_item(MenuId::Settings.into(), "Settings", "Open application settings")
        .append_separator()
        .append_item(MenuId::ScanQrCode.into(), "Scan QR Code\tCtrl+Shift+Q", "Scan QR code from screen")
        .append_item(MenuId::ImportNodeFile.into(), "Import Node File", "Import node file")
        .append_item(MenuId::New.into(), "New", "Create new node")
        .append_separator()
        .append_check_item(MenuId::RunNode.into(), "Run Node\tF5", "Run node client")
        .append_check_item(MenuId::SystemProxy.into(), "System Proxy", "Use OverTLS as the system proxy")
        .append_check_item(MenuId::Tun2proxy.into(), "Tun2proxy\tShift+F5", "Tun2proxy service")
        .append_separator()
        .append_item(MenuId::Quit.into(), "Quit\tCtrl+Q", "Quit the application")
        .build();

    // Nodes menu
    let nodes_menu = Menu::builder()
        .append_item(MenuId::ViewDetails.into(), "View Details", "View node details")
        .append_item(MenuId::ExportNode.into(), "Export Node", "Export node")
        .append_item(MenuId::ShowQrCode.into(), "Show QR Code", "Show QR code for node")
        .append_separator()
        .append_item(MenuId::Delete.into(), "Delete\tDel", "Delete node")
        .append_separator()
        .append_item(MenuId::Copy.into(), "Copy\tCtrl+C", "Copy node")
        .append_item(MenuId::Paste.into(), "Paste\tCtrl+V", "Paste node")
        .build();

    let refresh_info = "Refresh all subscription URLs in the background";
    let auto_info = "Toggle automatic subscription refresh";
    // Subscriptions menu
    let subscriptions_menu = Menu::builder()
        .append_item(MenuId::Subscribe.into(), "Subscribe", "Add a new subscription URL")
        .append_item(MenuId::EditSubscription.into(), "Edit", "Edit the selected subscription URL")
        .append_item(MenuId::DeleteSubscription.into(), "Delete", "Delete the selected subscription")
        .append_separator()
        .append_item(MenuId::RefreshSubscriptions.into(), "Refresh all subscriptions", refresh_info)
        .append_separator()
        .append_check_item(MenuId::AutoRefreshSubscriptions.into(), "Refresh automatically", auto_info)
        .build();

    // Help menu
    let help_menu = Menu::builder()
        .append_item(MenuId::About.into(), "About", "Show about dialog")
        .build();

    let menubar = MenuBar::builder()
        .append(main_menu, "Main")
        .append(nodes_menu, "Nodes")
        .append(subscriptions_menu, "Subscriptions")
        .append(help_menu, "Help")
        .build();
    frame.set_menu_bar(menubar);

    // ensure the menu items have the correct checked state at startup as well
    if let Some(mbar) = frame.get_menu_bar() {
        sync_menu(&mbar, &cfg_clone);
    }

    let proxy_safety_toolbar = toolbar_opt;
    let proxy_safety_cfg = cfg_clone.clone();

    // A shared UI timer handles status refresh, activation polling,
    // toolbar/menu sync, and autosave checks.
    let status_timer = Timer::new(&frame);
    status_timer.on_tick(move |_evt| {
        if shutting_down_for_status.load(Ordering::Acquire) {
            return;
        }
        if let Some(act_rx) = &activation_rx
            && act_rx.try_recv().is_ok()
        {
            restore_main_window(&frame_for_refresh_ui);
        }

        if core::is_global_node_running()
            && let Some(overtls_cfg) = core::get_global_running_node()
            && let Some(listen_address) = overtls_cfg.listen_address()
        {
            status_bar_clone.set_status_text(&format!("Listening on {listen_address}"), 0);
        } else {
            status_bar_clone.set_status_text("Ready", 0);
        }

        let proxy = if systemproxy::SystemProxy::is_enabled() { "ON" } else { "OFF" };
        status_bar_clone.set_status_text(&format!("System Proxy: {}", proxy), 1);
        status_bar_clone.set_status_text(&format!("TUN mode: {}", if core::is_tun2proxy_running() { "ON" } else { "OFF" }), 2);

        while let Ok(result) = refresh_result_rx.try_recv() {
            apply_refresh_result(&frame_for_refresh_ui, &cfg_for_refresh_ui, &model_for_refresh_ui, result);
        }

        if let Some(toolbar) = &proxy_safety_toolbar {
            sync_toolbar(toolbar);
        }
        if let Some(mbar) = frame_for_refresh_ui.get_menu_bar() {
            sync_menu(&mbar, &proxy_safety_cfg);
        }

        if settings::is_dirty()
            && let Some(servers) = model_for_autosave.with_userdata_mut::<Rc<RefCell<ServerList>>, Vec<ServerNode>>(|list_rc| {
                list_rc.borrow().nodes.iter().map(|rc| rc.borrow().clone()).collect()
            })
        {
            let mut cfg_lock = cfg_for_autosave.lock().unwrap();
            cfg_lock.servers = Some(servers);
            if settings::save_settings(&cfg_lock) {
                log::debug!("Auto-saved dirty settings.");
            } else {
                log::error!("Auto-save of dirty settings failed.");
            }
        }
    });
    status_timer.start(1000, false);
    *ui_timer_holder.borrow_mut() = Some(status_timer);

    let cfg_for_auto_refresh = cfg_clone.clone();
    let refresh_result_tx_for_auto = refresh_result_tx.clone();
    let shutting_down_for_auto_refresh = shutting_down_for_ui.clone();
    std::thread::spawn(move || {
        let mut next_refresh = None;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            if shutting_down_for_auto_refresh.load(Ordering::Acquire) {
                break;
            }

            let (enabled, interval) = {
                let cfg = cfg_for_auto_refresh.lock().unwrap();
                (
                    cfg.subscription_auto_refresh.unwrap_or(false),
                    std::time::Duration::from_secs(cfg.subscription_refresh_interval_minutes.unwrap_or(10).max(1) * 60),
                )
            };

            if !enabled {
                next_refresh = None;
                continue;
            }

            let deadline = next_refresh.get_or_insert_with(|| std::time::Instant::now() + interval);
            if std::time::Instant::now() < *deadline {
                continue;
            }

            *deadline = std::time::Instant::now() + interval;
            refresh_subscriptions(&cfg_for_auto_refresh, refresh_result_tx_for_auto.clone(), false);
        }
    });

    let subscriptions_list_handle: Rc<RefCell<Option<DataViewListCtrl>>> = Rc::new(RefCell::new(None));
    let selected_subscription_row: Rc<RefCell<Option<usize>>> = Rc::new(RefCell::new(None));
    let notebook_ref: Rc<RefCell<Option<Notebook>>> = Rc::new(RefCell::new(None));

    // Dynamically enable/disable Node menu items when the menu bar opens
    // Disable actions that require a selection if none is present
    let frame_for_menu_open = frame;
    let notebook_for_menu_open = notebook_ref.clone();
    let subscriptions_list_handle_for_open = subscriptions_list_handle.clone();
    let cfg_on_menu_opened = cfg_clone.clone();
    frame.on_menu_opened(move |event: wxdragon::MenuEventData| {
        // Only handle the menubar case here; popup menus use a different path
        if event.is_popup() {
            log::info!("Popup menu opened, skipping dynamic enable/disable.");
            return;
        }
        if let Some(mbar) = frame_for_menu_open.get_menu_bar() {
            let has_sel = selection_ctx::has_pending_details();
            // Items that require a selection
            let gated = [
                MenuId::ViewDetails,
                MenuId::ExportNode,
                MenuId::ShowQrCode,
                MenuId::Delete,
                MenuId::Copy,
            ];
            for id in gated {
                // Enable only if there is a pending selection
                let _ = mbar.enable_item(id.into(), has_sel);
            }
            let paste_enabled = wxdragon::Clipboard::get().get_text().is_some_and(|text| !text.trim().is_empty());
            let _ = mbar.enable_item(MenuId::Paste.into(), paste_enabled);

            let sub_has_sel = if let Some(notebook) = &*notebook_for_menu_open.borrow() {
                notebook.selection() == 1
                    && subscriptions_list_handle_for_open
                        .borrow()
                        .as_ref()
                        .is_some_and(|list| list.get_selected_row().is_some())
            } else {
                false
            };
            let _ = mbar.enable_item(MenuId::EditSubscription.into(), sub_has_sel);
            let _ = mbar.enable_item(MenuId::DeleteSubscription.into(), sub_has_sel);
            let _ = mbar.enable_item(MenuId::RefreshSubscriptions.into(), !is_refresh_in_progress());

            // also update the checked state of our three toggle actions
            sync_menu(&mbar, &cfg_on_menu_opened);
        }
    });

    let model_for_menu = model.clone();
    let cfg_for_menu = cfg_clone.clone();
    let notebook_for_menu = notebook_ref.clone();
    let subscriptions_list_handle_for_menu = subscriptions_list_handle.clone();
    let selected_subscription_row_for_menu = selected_subscription_row.clone();
    let refresh_result_tx_for_menu = refresh_result_tx.clone();
    frame.on_menu(move |event| {
        let id = event.get_id();
        if id == MenuId::Quit as i32 {
            frame.close(true);
            return;
        }

        // special handling for the three toggle tools
        if id == MenuId::RunNode as Id {
            // UI-level behavior: when no node is selected, switch to the Nodes page.
            // Keep this here so core remains focused on service start logic only.
            if !selection_ctx::has_pending_details()
                && let Some(notebook) = *notebook_for_menu.borrow()
            {
                notebook.set_selection(0);
            }

            if core::is_global_node_running() {
                let _ = core::stop_running_node();
            } else {
                core::start_selected_node(&frame, &model_for_menu, &cfg_for_menu);
            }
        } else if id == MenuId::Tun2proxy as Id {
            if !run_as::is_elevated() {
                // action not allowed without admin rights
                let dlg = MessageDialog::builder(&frame, "Tun2Proxy requires administrator privileges.", "Permission Denied")
                    .with_style(MessageDialogStyle::OK | MessageDialogStyle::IconWarning)
                    .build();
                let _ = dlg.show_modal();
                dlg.destroy();
            } else if core::is_tun2proxy_running() {
                let _ = core::stop_tun2proxy_only();
            } else {
                core::start_tun2proxy_only(&frame, &cfg_for_menu);
            }
        } else if id == MenuId::Subscribe as i32 {
            prompt_add_subscription(&frame, &cfg_for_menu, &subscriptions_list_handle_for_menu, &notebook_for_menu);
        } else if id == MenuId::EditSubscription as i32 {
            if let Some(row) = *selected_subscription_row_for_menu.borrow() {
                prompt_edit_subscription(&frame, &cfg_for_menu, row, &subscriptions_list_handle_for_menu);
            }
        } else if id == MenuId::DeleteSubscription as i32 {
            if let Some(row) = *selected_subscription_row_for_menu.borrow() {
                prompt_delete_subscription(&frame, &cfg_for_menu, row, &subscriptions_list_handle_for_menu);
            }
        } else if id == MenuId::RefreshSubscriptions as i32 {
            refresh_subscriptions(&cfg_for_menu, refresh_result_tx_for_menu.clone(), true);
        } else if id == MenuId::AutoRefreshSubscriptions as i32 {
            let enabled = !cfg_for_menu.lock().unwrap().subscription_auto_refresh.unwrap_or(false);
            {
                let mut cfg_lock = cfg_for_menu.lock().unwrap();
                cfg_lock.subscription_auto_refresh = Some(enabled);
                settings::save_settings(&cfg_lock);
            }
            if let Some(mbar) = frame.get_menu_bar() {
                mbar.check_item(MenuId::AutoRefreshSubscriptions.into(), enabled);
            }
        } else if id == MenuId::Delete as i32 {
            if let Some(notebook) = *notebook_for_menu.borrow()
                && notebook.selection() == 1
                && let Some(row) = *selected_subscription_row_for_menu.borrow()
            {
                prompt_delete_subscription(&frame, &cfg_for_menu, row, &subscriptions_list_handle_for_menu);
            } else {
                menu_actions::handle_menu_command(&frame, &model_for_menu, id, &cfg_for_menu);
            }
        } else {
            menu_actions::handle_menu_command(&frame, &model_for_menu, id, &cfg_for_menu);
        }

        // each time we're about to handle something, refresh toolbar state
        if let Some(tb) = &toolbar_opt {
            sync_toolbar(tb);
        }
        // and keep the menubar entries checked appropriately as well
        if let Some(mbar) = frame.get_menu_bar() {
            sync_menu(&mbar, &cfg_for_menu);
        }
    });

    let os_shuting_down = Arc::new(AtomicBool::new(false));
    let os_shuting_down_1 = os_shuting_down.clone();
    app.on_query_end_session(move |_evt| {
        log::info!("OS is shutting down, stopping services.");
        os_shuting_down_1.store(true, Ordering::Release);
    });

    // clone config for use in close/destroy handlers
    let cfg_for_close = cfg_clone.clone();
    let shutting_down_for_close = shutting_down_for_ui.clone();
    let logview_panel_for_close = Rc::new(Cell::new(None::<Panel>));
    let logview_panel_for_close_event = logview_panel_for_close.clone();

    frame.on_close(move |evt| {
        if let wxdragon::WindowEventData::General(event) = &evt {
            // Record current position/size before hiding – otherwise the window will be
            // hidden and get_position() returns (-1,-1) which ends up in settings.
            let pos = frame.get_position();
            let size = frame.get_size();
            // only store positive coordinates; hide/minimized windows return (-1,-1)
            let log_view_height = logview_panel_for_close_event
                .get()
                .map(|panel| panel.get_size().height)
                .filter(|height| *height > 0)
                .map(|height| height as usize);
            let mut cfg_lock = cfg_for_close.lock().unwrap();
            let previous_log_view_height = cfg_lock.window.as_ref().and_then(|window| window.log_view_height);
            if pos.x >= 0 && pos.y >= 0 && size.width > 0 && size.height > 0 {
                let win = WindowConfig::new(pos, size, log_view_height.or(previous_log_view_height));
                cfg_lock.window = Some(win);
            } else {
                log::warn!("Skipping write of invalid window geometry ({:?}, {:?})", pos, size);
                if let Some(height) = log_view_height {
                    cfg_lock.window.get_or_insert_with(WindowConfig::default).log_view_height = Some(height);
                }
            }
            if !settings::save_settings(&cfg_lock) {
                log::error!("Failed to save window geometry and log view height.");
            }

            let clear_up_env = || {
                shutting_down_for_close.store(true, Ordering::Release);
                systemproxy::SystemProxy::stop().ok();
                let _ = core::stop_all_services();
            };

            if event.can_veto() {
                if os_shuting_down.load(Ordering::Acquire) {
                    log::info!("OS is shutting down, allowing window to close.");
                    clear_up_env();
                    return;
                }
                // If the close event is the window's default behavior (not from the taskbar menu or main menu)
                // we veto the close and hide the window instead
                log::debug!("Close event vetoed, hiding window instead of closing.");
                event.veto();
                do_hide_frame(&frame);
            } else {
                log::debug!("Close event cannot be vetoed, allowing window to close.");
                clear_up_env();
            }
        }
    });

    let model_for_destroy = model.clone();
    let cfg_for_destroy = cfg_clone.clone();
    let shutting_down_for_destroy = shutting_down_for_ui.clone();
    frame.on_destroy(move |_data| {
        shutting_down_for_destroy.store(true, Ordering::Release);

        // Persist current servers from the model back to settings
        if let Some(servers) = model_for_destroy.with_userdata_mut::<Rc<RefCell<ServerList>>, Vec<ServerNode>>(|list_rc| {
            list_rc.borrow().nodes.iter().map(|rc| rc.borrow().clone()).collect()
        }) {
            cfg_for_destroy.lock().unwrap().servers = Some(servers);
        }

        // Clean up the TaskBarIcon, it's important to call destroy() to remove the icon from the system tray,
        // or we can't exit the application main loop.
        taskbar.destroy();

        // Clean up the tray icon menu to release rust closures attached to menu items
        tray_icon_menu.destroy_menu();

        let _ = ui_timer_holder.take();
    });

    // --- Main Panel Layout ---
    let main_panel = Panel::builder(&frame).build();

    let notebook = Notebook::builder(&main_panel).build();
    *notebook_ref.borrow_mut() = Some(notebook);
    let nodes_panel = dataview::create_data_view_panel(&notebook, &model, &frame, &cfg_clone);
    let subscriptions = cfg_clone.lock().unwrap().get_subscriptions();
    let subscriptions_panel = create_subscriptions_panel(&notebook, &subscriptions, &subscriptions_list_handle, &selected_subscription_row);
    notebook.add_page(&nodes_panel, "Nodes", true, None);
    notebook.add_page(&subscriptions_panel, "Subscriptions", false, None);

    // Integrate LogView module (bottom pane)
    let log_color_output = cfg_clone
        .lock()
        .ok()
        .and_then(|c| c.logging.clone())
        .and_then(|ls| ls.log_color_output)
        .unwrap_or_default();
    let logview_panel = logview::LogViewPanel::new(&main_panel, log_color_output);
    logview_panel_for_close.set(Some(logview_panel.panel));
    // Register the TextCtrl in UI-thread-local storage for callbacks
    logview::LOG_TEXT_CTRL.with(|cell| {
        *cell.borrow_mut() = Some(logview_panel.text_ctrl);
    });

    // Use AUI manager to layout the notebook and log view as dockable panes.
    let mgr = AuiManager::builder(&main_panel).build();
    mgr.add_pane_with_info(
        &notebook,
        AuiPaneInfo::new()
            .with_name("main_notebook")
            .with_caption("Main")
            .caption_visible(false)
            .center_pane()
            .pane_border(false)
            .dockable(true)
            .movable(false)
            .floatable(false)
            .best_size(800, 400),
    );
    mgr.add_pane_with_info(
        &logview_panel.panel,
        AuiPaneInfo::new()
            .with_name("log_view")
            .with_caption("Log View")
            .caption_visible(true)
            .bottom()
            .layer(1)
            .position(0)
            .pane_border(true)
            .gripper(false)
            .floatable(true)
            .dockable(true)
            .movable(true)
            .min_size(400, 160)
            .best_size(800, log_view_height)
            .dock_size(log_view_height)
            .close_button(false)
            .maximize_button(true),
    );

    let main_sizer = BoxSizer::builder(Orientation::Vertical).build();
    main_sizer.add(&main_panel, 1, SizerFlag::Expand | SizerFlag::All, 0);
    frame.set_sizer(main_sizer, true);

    // Pump log_queue into the LogView TextCtrl using UI-thread callbacks
    {
        let ui_log_queue = log_queue.clone();
        let shutting_down_for_logs = shutting_down_for_ui.clone();
        std::thread::spawn(move || {
            // Throttle updates a bit to avoid overwhelming the UI
            const SLEEP_MS: u64 = 1000;
            const MAX_LOG_LINES: usize = 1000;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(SLEEP_MS));

                if shutting_down_for_logs.load(Ordering::Acquire) {
                    break;
                }

                // Drain only a bounded chunk each tick so a log flood cannot starve the UI thread.
                let mut batch: Vec<(log::Level, String, String)> = Vec::new();
                if let Ok(mut q) = ui_log_queue.lock() {
                    let drain_count = q.len().min(LOG_BATCH_LIMIT);
                    if drain_count > 0 {
                        batch.extend(q.drain(..drain_count));
                    }
                }

                if batch.is_empty() {
                    continue;
                }

                // Pre-format text in the background thread; Strings are Send
                let log_lines: Vec<(log::Level, String)> = batch
                    .into_iter()
                    .map(|(level, module, msg)| {
                        // Example: "[2025-06-01T12:34:56Z INFO module] message\n"
                        let ts = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
                        let line = format!("[{ts} {:<5} {}] {}\n", level, module, msg);
                        (level, line)
                    })
                    .collect();

                // Apply text update on the UI thread using a ring buffer (stable trimming)
                // Respect user's auto-scroll preference from settings
                let cfg_for_autoscroll = cfg_clone.clone();
                let shutting_down_for_callback = shutting_down_for_logs.clone();
                wxdragon::call_after(Box::new(move || {
                    if shutting_down_for_callback.load(Ordering::Acquire) {
                        return;
                    }
                    let auto_scroll = cfg_for_autoscroll
                        .lock()
                        .ok()
                        .and_then(|c| c.logging.clone())
                        .and_then(|ls| ls.log_auto_scroll)
                        .unwrap_or_default();
                    logview::ui_append_logs(log_lines, MAX_LOG_LINES, auto_scroll);
                }));
            }
        });
    }

    frame.show(true);
    frame.layout();
    mgr.update();
}

pub fn restart_as_admin() -> std::io::Result<std::process::ExitStatus> {
    log::debug!("Not running as admin, trying to elevate...");
    let status = run_as::restart_self_elevated(None, true, false, Some(std::time::Duration::from_secs(10)))?;
    Ok(status.unwrap_or_default())
}

// helper to update all three toggle buttons according to actual running state
fn sync_toolbar(tb: &wxdragon::widgets::ToolBar) {
    let running = core::is_global_node_running();
    tb.toggle_tool(MenuId::RunNode as Id, running);
    tb.set_tool_short_help(MenuId::RunNode as Id, if running { "Stop node" } else { "Start node" });

    let t2p = core::is_tun2proxy_running();
    tb.toggle_tool(MenuId::Tun2proxy as Id, t2p);
    tb.set_tool_short_help(MenuId::Tun2proxy as Id, if t2p { "Stop Tun2Proxy" } else { "Start Tun2Proxy" });

    let system_proxy = systemproxy::SystemProxy::is_enabled();
    tb.toggle_tool(MenuId::SystemProxy as Id, system_proxy);
    tb.set_tool_short_help(
        MenuId::SystemProxy as Id,
        if system_proxy {
            "Disable System Proxy"
        } else {
            "Use OverTLS as the system proxy"
        },
    );
}

// helper to update the checked state of the same three actions on the main menu
fn sync_menu(mb: &wxdragon::menus::MenuBar, cfg: &std::sync::Arc<std::sync::Mutex<settings::AppSettings>>) {
    if !run_as::is_elevated() {
        // If not elevated, ensure the Tun2Proxy menu item is disabled
        mb.enable_item(MenuId::Tun2proxy.into(), false);
    }

    let overtls_running = core::is_global_node_running();

    mb.check_item(MenuId::RunNode.into(), overtls_running);
    mb.check_item(MenuId::Tun2proxy.into(), core::is_tun2proxy_running());
    let system_proxy = systemproxy::SystemProxy::is_enabled();
    mb.check_item(MenuId::SystemProxy.into(), system_proxy);

    let enable_auto_refresh = cfg.lock().unwrap().subscription_auto_refresh.unwrap_or(false);
    mb.check_item(MenuId::AutoRefreshSubscriptions.into(), enable_auto_refresh);
}

fn restore_main_window(frame: &Frame) {
    frame.show(true);
    // frame.iconize(true);
    frame.iconize(false);
    frame.raise();
    frame.set_focus();
}

#[allow(dead_code)]
fn toggle_main_window_from_tray(frame: &Frame) {
    if frame.is_shown() && !frame.is_iconized() {
        do_hide_frame(frame);
    } else {
        restore_main_window(frame);
    }
}

fn do_hide_frame(frame: &Frame) {
    if (run_as::is_elevated() && (cfg!(target_os = "linux") || cfg!(target_os = "windows"))) || cfg!(target_os = "macos") {
        // Hiding the window while elevated can cause issues with focus and taskbar icon visibility.
        // Instead of hiding, we minimize the window to keep it accessible.
        frame.iconize(true);
    } else {
        frame.show(false);
    }
}

fn prompt_add_subscription(
    parent: &dyn WxWidget,
    cfg: &AppSettingsRef,
    subscriptions_list_handle: &Rc<RefCell<Option<DataViewListCtrl>>>,
    notebook_ref: &Rc<RefCell<Option<Notebook>>>,
) {
    let dialog = TextEntryDialog::builder(parent, "Enter a valid subscription URL:", "Subscribe")
        .with_default_value("https://")
        .with_size(Size::new(600, 150))
        .build();

    if dialog.show_modal() != ID_OK {
        dialog.destroy();
        return;
    }

    let url_text = dialog.get_value().unwrap_or_default().trim().to_string();
    dialog.destroy();
    if url_text.is_empty() {
        log::warn!("Subscription URL cannot be empty.");
        return;
    }

    let parsed_url = match url::Url::parse(&url_text) {
        Ok(url) => url,
        Err(err) => {
            log::warn!("Invalid subscription URL: {err}");
            return;
        }
    };

    cfg.lock().unwrap().add_subscription(parsed_url);
    let subscriptions = cfg.lock().unwrap().get_subscriptions();
    if let Some(list) = &*subscriptions_list_handle.borrow() {
        refresh_subscriptions_list(list, &subscriptions);
    }
    if let Some(notebook) = &*notebook_ref.borrow() {
        notebook.set_selection(1);
    }
}

fn refresh_subscriptions_list(list: &DataViewListCtrl, subscriptions: &[url::Url]) {
    list.delete_all_items();

    for url in subscriptions {
        let values = [Variant::from_string(url.as_str())];
        list.append_item(&values);
    }
}

fn prompt_delete_subscription(
    parent: &dyn WxWidget,
    cfg: &AppSettingsRef,
    row: usize,
    subscriptions_list_handle: &Rc<RefCell<Option<DataViewListCtrl>>>,
) {
    let subscriptions = cfg.lock().unwrap().get_subscriptions();
    if row >= subscriptions.len() {
        return;
    }

    let url = &subscriptions[row];
    let message = format!("Are you sure you want to delete the subscription URL:\n\n{}", url.as_str());
    let dialog = MessageDialog::builder(parent, &message, "Confirm Delete")
        .with_style(MessageDialogStyle::OK | MessageDialogStyle::Cancel | MessageDialogStyle::IconQuestion)
        .build();

    if dialog.show_modal() == ID_OK {
        delete_subscription(cfg, url, subscriptions_list_handle);
    }
    dialog.destroy();
}

fn prompt_edit_subscription(
    parent: &dyn WxWidget,
    cfg: &AppSettingsRef,
    row: usize,
    subscriptions_list_handle: &Rc<RefCell<Option<DataViewListCtrl>>>,
) {
    let subscriptions = cfg.lock().unwrap().get_subscriptions();
    if row >= subscriptions.len() {
        return;
    }

    let current_url = subscriptions[row].clone();
    let dialog = TextEntryDialog::builder(parent, "Edit subscription URL:", "Edit Subscription")
        .with_default_value(current_url.as_str())
        .with_size(Size::new(600, 150))
        .build();

    if dialog.show_modal() != ID_OK {
        dialog.destroy();
        return;
    }

    let url_text = dialog.get_value().unwrap_or_default().trim().to_string();
    dialog.destroy();
    if url_text.is_empty() {
        log::warn!("Subscription URL cannot be empty.");
        return;
    }

    let parsed_url = match url::Url::parse(&url_text) {
        Ok(url) => url,
        Err(err) => {
            log::warn!("Invalid subscription URL: {err}");
            return;
        }
    };

    let mut cfg_lock = cfg.lock().unwrap();
    if !cfg_lock.replace_subscription(&current_url, parsed_url) {
        log::warn!("Failed to replace subscription URL: {}", current_url);
        return;
    }

    if let Some(list) = &*subscriptions_list_handle.borrow() {
        refresh_subscriptions_list(list, &cfg_lock.get_subscriptions());
    }
}

fn delete_subscription(cfg: &AppSettingsRef, url: &url::Url, subscriptions_list_handle: &Rc<RefCell<Option<DataViewListCtrl>>>) {
    let mut cfg_lock = cfg.lock().unwrap();
    if !cfg_lock.remove_subscription(url) {
        log::warn!("Subscription URL not found for deletion: {}", url);
        return;
    }

    if let Some(list) = &*subscriptions_list_handle.borrow() {
        refresh_subscriptions_list(list, &cfg_lock.get_subscriptions());
    }
}

fn create_subscriptions_panel(
    parent: &dyn WxWidget,
    subscriptions: &[url::Url],
    subscriptions_list_handle: &Rc<RefCell<Option<DataViewListCtrl>>>,
    selected_subscription_row: &Rc<RefCell<Option<usize>>>,
) -> Panel {
    let panel = Panel::builder(parent).build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();

    let subscription_list = DataViewListCtrl::builder(&panel)
        .with_size(Size::new(760, 500))
        .with_style(DataViewStyle::Multiple | DataViewStyle::RowLines | DataViewStyle::VerticalRules)
        .build();

    subscription_list.append_text_column(
        "URL",
        0,
        DataViewAlign::Left,
        760,
        DataViewColumnFlags::Resizable | DataViewColumnFlags::Sortable,
    );

    let selected_subscription_row_for_context = selected_subscription_row.clone();
    subscription_list.on_item_context_menu(move |event| {
        if let Some(row) = event.get_row() {
            let row_usize = row as usize;
            *selected_subscription_row_for_context.borrow_mut() = Some(row_usize);
            subscription_list.select_row(row_usize);
            subscription_list.set_focus();

            let mut menu = Menu::builder()
                .append_item(MenuId::EditSubscription.into(), "Edit", "Edit the selected subscription URL")
                .append_item(MenuId::DeleteSubscription.into(), "Delete", "Delete the selected subscription")
                .build();

            let screen_point = event.get_position().map(|p| subscription_list.client_to_screen(p));
            panel.popup_menu(&mut menu, screen_point);
        }
    });

    let selected_subscription_row_for_selection = selected_subscription_row.clone();
    subscription_list.on_selection_changed(move |_event| {
        if let Some(row) = subscription_list.get_selected_row() {
            *selected_subscription_row_for_selection.borrow_mut() = Some(row);
        } else {
            *selected_subscription_row_for_selection.borrow_mut() = None;
        }
    });

    *subscriptions_list_handle.borrow_mut() = Some(subscription_list);
    if let Some(list) = &*subscriptions_list_handle.borrow() {
        refresh_subscriptions_list(list, subscriptions);
    }

    if let Some(list) = &*subscriptions_list_handle.borrow() {
        sizer.add(list, 1, SizerFlag::Expand | SizerFlag::All, 8);
    }
    panel.set_sizer(sizer, true);

    panel
}
