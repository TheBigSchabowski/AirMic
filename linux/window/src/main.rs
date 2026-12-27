//! Fenster für AirMic. Es redet nur über den Unix-Socket mit dem Empfänger; der läuft ohne
//! Fenster genauso weiter.

mod client;
mod pairing;
mod view;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

/// Heißt wie die .desktop-Datei, damit Name und Symbol in Dock und Übersicht stimmen.
const APP_ID: &str = "io.github.thebigschabowski.AirMic";

fn main() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    app.connect_startup(|_| {
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("style.css"));
        let display = gdk::Display::default().expect("GTK läuft nur mit Display");
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    });
    // Ein zweiter Start landet ebenfalls hier und holt nur das vorhandene Fenster nach vorne.
    let view = std::cell::OnceCell::new();
    app.connect_command_line(move |app, line| {
        let view = view.get_or_init(|| view::View::new(app));
        view.window.present();
        if line.arguments().iter().any(|argument| argument == "--pair") {
            view.pair();
        }
        glib::ExitCode::SUCCESS
    });
    app.run()
}
