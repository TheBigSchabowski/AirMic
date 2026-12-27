//! Das Hauptfenster: Zustand, Handys, Einstellungen.

use crate::client::{Client, Device, Event, Status};
use crate::pairing::Pairing;
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

pub struct View {
    pub window: adw::ApplicationWindow,
    client: Rc<Client>,
    pairing: Rc<Pairing>,
    toasts: adw::ToastOverlay,
    pages: gtk::Stack,
    stopped: adw::StatusPage,
    start: gtk::Button,

    mic: gtk::Button,
    mic_icon: gtk::Image,
    title: gtk::Label,
    detail: gtk::Label,
    level: gtk::LevelBar,

    phones: adw::PreferencesGroup,
    empty: adw::ActionRow,
    rows: RefCell<Vec<Rc<PhoneRow>>>,

    enabled: adw::SwitchRow,
    on_demand: adw::SwitchRow,
    autostart: adw::SwitchRow,

    status: RefCell<Option<Status>>,
    /// Wahr, während das Fenster einen Stand übernimmt: Dann sind Änderungen nicht vom Nutzer.
    filling: Rc<Cell<bool>>,
    outdated: Cell<bool>,
    /// Beim Öffnen wird ein fehlender Empfänger einmal von selbst gestartet.
    launched: Cell<bool>,
    pair_wanted: Cell<bool>,
}

struct PhoneRow {
    id: String,
    row: adw::ExpanderRow,
    name: adw::EntryRow,
    volume: gtk::Scale,
    /// Die Lautstärke wird gerade gezogen und ist noch nicht abgeschickt.
    dragging: Rc<RefCell<Option<glib::SourceId>>>,
}

impl View {
    pub fn new(app: &adw::Application) -> Rc<View> {
        let (client, events) = Client::start();
        let client = Rc::new(client);

        let mic_icon = gtk::Image::from_icon_name("audio-input-microphone-symbolic");
        let mic = gtk::Button::builder()
            .child(&mic_icon)
            .halign(gtk::Align::Center)
            .css_classes(["mic", "circular"])
            .build();
        let title = gtk::Label::builder().css_classes(["title-2"]).wrap(true).build();
        title.set_justify(gtk::Justification::Center);
        let detail = gtk::Label::builder().css_classes(["dim-label", "numeric"]).wrap(true).build();
        detail.set_justify(gtk::Justification::Center);
        let level = gtk::LevelBar::builder().css_classes(["sound"]).margin_top(6).build();
        for name in [gtk::LEVEL_BAR_OFFSET_LOW, gtk::LEVEL_BAR_OFFSET_HIGH, gtk::LEVEL_BAR_OFFSET_FULL] {
            level.remove_offset_value(Some(name));
        }
        let hero = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
        hero.append(&mic);
        hero.append(&title);
        hero.append(&detail);
        hero.append(&level);
        let top = adw::PreferencesGroup::new();
        top.add(&hero);

        let add = gtk::Button::builder()
            .child(&adw::ButtonContent::builder().icon_name("list-add-symbolic").label("Koppeln").build())
            .css_classes(["flat"])
            .build();
        let phones = adw::PreferencesGroup::builder().title("Handys").header_suffix(&add).build();
        let empty = adw::ActionRow::builder()
            .title("Noch kein Handy gekoppelt")
            .subtitle("Installiere AirMic auf dem Handy und klicke hier auf „Koppeln“.")
            .build();
        phones.add(&empty);

        let switch = |title: &str, subtitle: &str| adw::SwitchRow::builder().title(title).subtitle(subtitle).build();
        let enabled = switch("Empfänger aktiv", "Aus: Kein Handy kann sich verbinden.");
        let on_demand = switch(
            "Mikrofon nur bei Bedarf",
            "Das Handy nimmt erst auf, wenn hier ein Programm zuhört. Schont Akku und Privatsphäre, \
             der allererste Moment kann dafür fehlen.",
        );
        let autostart = switch("Beim Anmelden starten", "AirMic läuft dann unsichtbar im Hintergrund.");
        let settings = adw::PreferencesGroup::builder().title("Einstellungen").build();
        settings.add(&enabled);
        settings.add(&on_demand);
        settings.add(&autostart);

        let page = adw::PreferencesPage::new();
        page.add(&top);
        page.add(&phones);
        page.add(&settings);

        let start = gtk::Button::builder()
            .label("Starten")
            .halign(gtk::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .build();
        let stopped = adw::StatusPage::builder()
            .icon_name("microphone-disabled-symbolic")
            .title("AirMic läuft nicht")
            .child(&start)
            .build();

        let pages = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).build();
        let wait = gtk::Spinner::builder().spinning(true).width_request(32).halign(gtk::Align::Center).build();
        pages.add_named(&wait, Some("wait"));
        pages.add_named(&page, Some("main"));
        pages.add_named(&stopped, Some("stopped"));
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&pages));
        let content = adw::ToolbarView::builder().content(&toasts).build();
        content.add_top_bar(&adw::HeaderBar::new());
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("AirMic")
            .default_width(460)
            .default_height(720)
            .width_request(340)
            .height_request(300)
            .content(&content)
            .build();

        let view = Rc::new(View {
            pairing: Pairing::new(&client),
            window,
            client,
            toasts,
            pages,
            stopped,
            start,
            mic,
            mic_icon,
            title,
            detail,
            level,
            phones,
            empty,
            rows: RefCell::default(),
            enabled,
            on_demand,
            autostart,
            status: RefCell::default(),
            filling: Rc::default(),
            outdated: Cell::new(false),
            launched: Cell::new(false),
            pair_wanted: Cell::new(false),
        });
        view.connect(&add);
        let weak = Rc::downgrade(&view);
        glib::spawn_future_local(async move {
            while let Ok(event) = events.recv().await {
                let Some(view) = weak.upgrade() else { return };
                view.handle(event);
            }
        });
        view
    }

    fn connect(self: &Rc<Self>, add: &gtk::Button) {
        let weak = Rc::downgrade(self);
        add.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.pair();
            }
        });
        let weak = Rc::downgrade(self);
        self.mic.connect_clicked(move |_| {
            let Some(view) = weak.upgrade() else { return };
            let muted = view.status.borrow().as_ref().is_some_and(|status| status.muted);
            view.client.send(if muted { "unmute" } else { "mute" });
        });
        let weak = Rc::downgrade(self);
        self.start.connect_clicked(move |_| {
            let Some(view) = weak.upgrade() else { return };
            view.pages.set_visible_child_name("wait");
            if view.outdated.get() { view.client.restart() } else { view.client.launch() }
        });
        for (row, on, off) in [
            (&self.enabled, "on", "off"),
            (&self.on_demand, "on-demand on", "on-demand off"),
            (&self.autostart, "autostart on", "autostart off"),
        ] {
            let (client, filling) = (self.client.clone(), self.filling.clone());
            row.connect_active_notify(move |row| {
                if !filling.get() {
                    client.send(if row.is_active() { on } else { off });
                }
            });
        }
    }

    /// Öffnet den Dialog zum Koppeln, sobald der Empfänger einen Code geliefert hat.
    pub fn pair(&self) {
        match self.status.borrow().as_ref() {
            Some(status) => {
                if !status.enabled {
                    self.client.send("on");
                }
                self.client.send("pair");
            }
            None => self.pair_wanted.set(true),
        }
    }

    fn handle(self: &Rc<Self>, event: Event) {
        match event {
            Event::Status(done, status) => {
                if self.client.is_current(done) {
                    self.show(status);
                }
            }
            Event::Code(code) => self.pairing.show(code, self.status.borrow().as_ref(), &self.window),
            Event::Problem(problem) => self.toast(&problem),
            Event::NotRunning if !self.launched.replace(true) => self.client.launch(),
            Event::NotRunning => self.stop_page(false),
            Event::Outdated => {
                self.launched.set(true);
                self.stop_page(true);
            }
        }
    }

    fn stop_page(&self, outdated: bool) {
        self.status.replace(None);
        self.outdated.set(outdated);
        let (title, text, button) = if outdated {
            ("AirMic wurde aktualisiert", "Im Hintergrund läuft noch die alte Version.", "Neu starten")
        } else {
            ("AirMic läuft nicht", "Ohne den Empfänger gibt es kein Handymikrofon.", "Starten")
        };
        self.stopped.set_title(title);
        self.stopped.set_description(Some(text));
        self.start.set_label(button);
        if self.pages.visible_child_name().as_deref() != Some("stopped") {
            self.pages.set_visible_child_name("stopped");
            self.start.grab_focus();
        }
    }

    fn toast(&self, text: &str) {
        // Text aus Gerätenamen ist kein Markup.
        self.toasts.add_toast(adw::Toast::builder().title(text).use_markup(false).timeout(4).build());
    }

    fn show(self: &Rc<Self>, status: Status) {
        self.launched.set(true);
        self.filling.set(true);
        self.show_state(&status);
        self.show_phones(&status);
        self.enabled.set_active(status.enabled);
        self.on_demand.set_active(status.on_demand);
        self.autostart.set_active(status.autostart);
        self.filling.set(false);
        self.pages.set_visible_child_name("main");
        if let Some(name) = self.pairing.update(&status) {
            self.toast(&format!("{name} ist gekoppelt"));
        }
        self.status.replace(Some(status));
        if self.pair_wanted.take() {
            self.pair();
        }
    }

    fn show_state(&self, status: &Status) {
        let connected = status.phone.is_some();
        let live = connected && !status.muted && status.listening;
        let (title, detail) = match &status.phone {
            _ if !status.enabled => ("Ausgeschaltet".into(), "Kein Handy kann sich verbinden.".into()),
            _ if !status.microphone_ready => ("Kein PipeWire".into(), "AirMic erreicht den Audiodienst nicht.".into()),
            None if status.paired.is_empty() => ("Kein Handy gekoppelt".into(), "Klicke unten auf „Koppeln“.".into()),
            None => ("Wartet auf Handy".into(), "Schalte AirMic auf dem Handy ein.".into()),
            Some(name) if status.muted => (name.clone(), "Stummgeschaltet".to_string()),
            Some(name) if status.in_use => (
                name.clone(),
                format!("Wird aufgenommen · {:.0} ms · {:.0} % Verlust", status.latency_ms, status.loss_percent),
            ),
            Some(name) if status.listening => (name.clone(), "Verbunden, Mikrofon an".to_string()),
            Some(name) => (name.clone(), "Bereit. Mikrofon aus, bis ein Programm zuhört.".to_string()),
        };
        self.title.set_label(&title);
        self.detail.set_label(&detail);
        for (class, wanted) in
            [("muted", connected && status.muted), ("live", live), ("waiting", connected && !status.muted && !live)]
        {
            if wanted { self.mic.add_css_class(class) } else { self.mic.remove_css_class(class) }
        }
        let silent = connected && status.muted;
        self.mic_icon.set_icon_name(Some(if silent {
            "microphone-sensitivity-muted-symbolic"
        } else {
            "audio-input-microphone-symbolic"
        }));
        self.mic.set_sensitive(connected);
        let action = if silent { "Ton wieder an" } else { "Stummschalten" };
        self.mic.set_tooltip_text(Some(action));
        self.mic.update_property(&[gtk::accessible::Property::Label(action)]);
        // Dezibel statt linear, wie in der App: Sonst rührt sich der Balken bei Sprache kaum.
        let level = status.level_percent / 100.0;
        self.level.set_value(if level > 0.001 { (1.0 + level.log10() / 3.0).clamp(0.0, 1.0) as f64 } else { 0.0 });
        self.level.set_visible(connected);
    }

    fn show_phones(self: &Rc<Self>, status: &Status) {
        let same = {
            let rows = self.rows.borrow();
            rows.len() == status.paired.len() && rows.iter().zip(&status.paired).all(|(row, d)| row.id == d.id)
        };
        if !same {
            for old in self.rows.take() {
                self.phones.remove(&old.row);
            }
            let rows: Vec<_> = status.paired.iter().map(|device| self.phone_row(device)).collect();
            rows.iter().for_each(|row| self.phones.add(&row.row));
            self.rows.replace(rows);
        }
        self.empty.set_visible(status.paired.is_empty());
        for (row, device) in self.rows.borrow().iter().zip(&status.paired) {
            let connected = status.phone_id.as_ref() == Some(&device.id);
            row.row.set_title(&glib::markup_escape_text(&device.name));
            row.row.set_subtitle(if connected { "Verbunden" } else { "Nicht verbunden" });
            // Nicht dazwischenfunken, solange jemand tippt oder am Regler zieht.
            if !row.name.is_focus() && row.name.focus_child().is_none() && row.name.text() != device.name {
                row.name.set_text(&device.name);
            }
            if row.dragging.borrow().is_none() {
                row.volume.set_value(device.gain_db as f64);
            }
        }
    }

    fn phone_row(self: &Rc<Self>, device: &Device) -> Rc<PhoneRow> {
        let id = device.id.clone();
        let row = adw::ExpanderRow::new();
        row.add_prefix(&gtk::Image::from_icon_name("phone-symbolic"));

        let name = adw::EntryRow::builder().title("Name").text(&device.name).show_apply_button(true).build();
        let (client, own) = (self.client.clone(), id.clone());
        name.connect_apply(move |entry| {
            let wanted = entry.text().trim().to_string();
            if !wanted.is_empty() {
                client.send(format!("rename {own} {wanted}"));
            }
        });
        row.add_row(&name);

        let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, -20.0, 20.0, 1.0);
        volume.set_value(device.gain_db as f64);
        volume.set_hexpand(true);
        volume.set_size_request(170, -1);
        volume.set_valign(gtk::Align::Center);
        volume.add_mark(0.0, gtk::PositionType::Bottom, None);
        volume.set_draw_value(true);
        volume.set_value_pos(gtk::PositionType::Right);
        volume.set_format_value_func(|_, value| format!("{value:+.0} dB"));
        volume.update_property(&[gtk::accessible::Property::Label("Lautstärke")]);
        let dragging: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
        let (client, own) = (self.client.clone(), id.clone());
        let (timer, filling) = (dragging.clone(), self.filling.clone());
        volume.connect_value_changed(move |scale| {
            if filling.get() {
                return;
            }
            // Erst schicken, wenn der Regler kurz ruht: Jede Änderung wird gespeichert.
            if let Some(old) = timer.take() {
                old.remove();
            }
            let command = format!("gain {own} {:.0}", scale.value());
            let (client, done) = (client.clone(), timer.clone());
            let source = glib::timeout_add_local_once(Duration::from_millis(150), move || {
                done.take();
                client.send(command);
            });
            timer.replace(Some(source));
        });
        let loudness = adw::ActionRow::builder().title("Lautstärke").build();
        loudness.add_suffix(&volume);
        row.add_row(&loudness);

        let remove = gtk::Button::builder()
            .label("Entfernen")
            .valign(gtk::Align::Center)
            .css_classes(["destructive-action"])
            .build();
        let weak = Rc::downgrade(self);
        let own = id.clone();
        remove.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.confirm_removal(&own);
            }
        });
        let removal = adw::ActionRow::builder()
            .title("Kopplung aufheben")
            .subtitle("Das Handy kommt danach nur mit einem neuen Code wieder herein.")
            .build();
        removal.add_suffix(&remove);
        row.add_row(&removal);
        Rc::new(PhoneRow { id, row, name, volume, dragging })
    }

    fn confirm_removal(&self, id: &str) {
        let status = self.status.borrow();
        let paired = status.as_ref().and_then(|status| status.paired.iter().find(|device| device.id == id));
        let Some(device) = paired else { return };
        let dialog = adw::AlertDialog::new(
            Some(&format!("{} entfernen?", device.name)),
            Some("Die Verbindung endet sofort. Zum erneuten Verbinden musst du das Handy neu koppeln."),
        );
        dialog.add_responses(&[("cancel", "Abbrechen"), ("remove", "Entfernen")]);
        dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let (client, id) = (self.client.clone(), id.to_string());
        dialog.connect_response(Some("remove"), move |_, _| client.send(format!("unpair {id}")));
        dialog.present(Some(&self.window));
    }
}
