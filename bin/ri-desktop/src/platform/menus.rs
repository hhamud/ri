use gpui::{App, Menu, MenuItem};

use crate::actions::{
    ExportSession, Interrupt, NewSession, OpenFiles, OpenLimits, OpenSettings, OpenTodos,
    OpenUsage, Quit, ToggleSessions, ToggleTheme,
};

pub fn install_menus(cx: &mut App) {
    cx.set_menus([
        Menu::new("RI").items([
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Quit RI", Quit),
        ]),
        Menu::new("Session").items([
            MenuItem::action("New Session", NewSession),
            MenuItem::action("Sessions", ToggleSessions),
            MenuItem::action("Interrupt", Interrupt),
            MenuItem::action("Export", ExportSession),
        ]),
        Menu::new("View").items([
            MenuItem::action("Toggle Theme", ToggleTheme),
            MenuItem::action("Files", OpenFiles),
            MenuItem::action("Usage", OpenUsage),
            MenuItem::action("Limits", OpenLimits),
            MenuItem::action("Todos", OpenTodos),
        ]),
    ]);
}
