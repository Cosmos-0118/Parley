use tray_icon::menu::{Menu, MenuItem, PredefinedMenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder};

use crate::config::Config;
use crate::ui::icon;

pub(crate) fn build(config: &Config) -> Result<TrayIcon, String> {
    let menu = Menu::new();
    for account in &config.account {
        let item = MenuItem::with_id(
            format!("show:{}", account.id),
            format!("Show {}", account.label),
            true,
            None,
        );
        menu.append(&item).map_err(|err| err.to_string())?;
    }
    let reload = MenuItem::with_id("reload", "Reload", true, None);
    let open_config = MenuItem::with_id("config", "Open config", true, None);
    let open_folder = MenuItem::with_id("folder", "Open profile folder", true, None);
    let quit = MenuItem::with_id("quit", "Quit Parley", true, None);
    menu.append(&PredefinedMenuItem::separator())
        .map_err(|err| err.to_string())?;
    menu.append(&reload).map_err(|err| err.to_string())?;
    menu.append(&open_config).map_err(|err| err.to_string())?;
    menu.append(&open_folder).map_err(|err| err.to_string())?;
    menu.append(&PredefinedMenuItem::separator())
        .map_err(|err| err.to_string())?;
    menu.append(&quit).map_err(|err| err.to_string())?;

    let (rgba, width, height) = icon::rgba(32);
    let icon = tray_icon::Icon::from_rgba(rgba, width, height).map_err(|err| err.to_string())?;
    TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip(format!("Parley ({})", config.hotkey))
        .with_icon(icon)
        .build()
        .map_err(|err| err.to_string())
}
