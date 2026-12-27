//! Dialog mit dem QR-Code zum Koppeln.

use crate::client::{Client, Device, Status};
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

const VALID: Duration = Duration::from_secs(300);

pub struct Pairing {
    dialog: adw::Dialog,
    code: Rc<RefCell<String>>,
    image: gtk::DrawingArea,
    remaining: gtk::Label,
    renew: gtk::Button,
    copy: gtk::Button,
    until: Cell<Option<Instant>>,
    known: RefCell<Vec<Device>>,
    connected: RefCell<Option<String>>,
}

impl Pairing {
    pub fn new(client: &Rc<Client>) -> Rc<Pairing> {
        let code = Rc::new(RefCell::new(String::new()));
        let image = gtk::DrawingArea::builder()
            .content_width(328)
            .content_height(328)
            .halign(gtk::Align::Center)
            .css_classes(["qr"])
            .accessible_role(gtk::AccessibleRole::Img)
            .build();
        image.update_property(&[gtk::accessible::Property::Label("QR-Code zum Koppeln")]);
        let shown = code.clone();
        image.set_draw_func(move |_, cairo, width, height| draw(&shown.borrow(), cairo, width.min(height)));

        let text = |text: &str| {
            gtk::Label::builder().label(text).wrap(true).justify(gtk::Justification::Center).build()
        };
        let remaining = text("");
        remaining.add_css_class("dim-label");
        remaining.add_css_class("numeric");
        let renew = gtk::Button::builder().label("Neuer Code").css_classes(["pill", "suggested-action"]).build();
        let copy = gtk::Button::builder().label("Code kopieren").css_classes(["pill"]).build();
        let buttons = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).build();
        buttons.append(&renew);
        buttons.append(&copy);
        let help = text(
            "Findet das Handy den PC nicht? Beide müssen im selben WLAN sein. Eine Firewall am PC muss \
             Port 47130 (TCP und UDP) aus dem Heimnetz durchlassen.",
        );
        let app = text("");
        app.set_markup(
            "Für einen Mac: „Code kopieren“ und dort in AirMic einfügen.\n\
             Noch keine App? <a href=\"https://github.com/TheBigSchabowski/AirMic/releases/latest\">Hier gibt es sie.</a>",
        );
        app.add_css_class("caption");
        help.add_css_class("caption");
        help.add_css_class("dim-label");

        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(16)
            .margin_start(24)
            .margin_end(24)
            .margin_top(6)
            .margin_bottom(24)
            .build();
        column.append(&text("Öffne AirMic auf dem Handy, tippe auf „Mit PC koppeln“ und scanne diesen Code."));
        column.append(&image);
        column.append(&remaining);
        column.append(&buttons);
        column.append(&app);
        column.append(&help);
        let content = adw::ToolbarView::builder()
            .content(&gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .child(&column)
                .build())
            .build();
        content.add_top_bar(&adw::HeaderBar::new());
        let dialog = adw::Dialog::builder().title("Handy koppeln").content_width(400).child(&content).build();

        let ask = client.clone();
        renew.connect_clicked(move |_| ask.send("pair"));
        let copied = code.clone();
        copy.connect_clicked(move |button| button.clipboard().set_text(&copied.borrow()));
        // Zugemacht heißt: Der Code soll nicht weiter gelten.
        let cancel = client.clone();
        dialog.connect_closed(move |_| cancel.send("pair-cancel"));

        Rc::new(Pairing {
            dialog,
            code,
            image,
            remaining,
            renew,
            copy,
            until: Cell::new(None),
            known: RefCell::default(),
            connected: RefCell::default(),
        })
    }

    /// Zeigt einen frischen Code an und öffnet den Dialog, falls er noch zu ist.
    pub fn show(&self, code: String, status: Option<&Status>, parent: &adw::ApplicationWindow) {
        self.code.replace(code);
        self.image.queue_draw();
        self.until.set(Some(Instant::now() + VALID));
        self.known.replace(status.map(|status| status.paired.clone()).unwrap_or_default());
        self.connected.replace(status.and_then(|status| status.phone_id.clone()));
        self.tick();
        if self.dialog.parent().is_none() {
            self.dialog.present(Some(parent));
        }
    }

    /// Verfolgt den Stand und liefert den Namen des Handys, sobald eines gekoppelt wurde.
    pub fn update(&self, status: &Status) -> Option<String> {
        self.until.get()?;
        self.dialog.parent()?;
        self.tick();
        if status.pairing {
            return None;
        }
        let known = self.known.borrow();
        let new = status.paired.iter().find(|device| known.iter().all(|old| old.id != device.id));
        // Auch ein schon bekanntes Handy darf neu koppeln, dann zählt die neue Verbindung.
        let again = status.paired.iter().find(|device| {
            Some(&device.id) == status.phone_id.as_ref() && status.phone_id != *self.connected.borrow()
        });
        let name = new.or(again)?.name.clone();
        self.until.set(None);
        self.dialog.close();
        Some(name)
    }

    fn tick(&self) {
        let left = self.until.get().map_or(0, |until| until.saturating_duration_since(Instant::now()).as_secs());
        let valid = left > 0;
        self.remaining.set_label(&if valid {
            format!("Noch {}:{:02} gültig, nur einmal verwendbar", left / 60, left % 60)
        } else {
            "Dieser Code ist abgelaufen.".into()
        });
        self.image.set_opacity(if valid { 1.0 } else { 0.15 });
        self.renew.set_visible(!valid);
        self.copy.set_visible(valid);
    }
}

/// Immer schwarz auf weiß, auch im dunklen Design: Viele Scanner lesen umgekehrte Codes nicht.
fn draw(code: &str, cairo: &gtk::cairo::Context, size: i32) {
    let Ok(qr) = qrcode::QrCode::new(code) else { return };
    const MARGIN: usize = 4;
    let modules = qr.width() + 2 * MARGIN;
    // Ganze Pixel, sonst entstehen graue Fugen.
    let cell = (size as usize / modules).max(1) as f64;
    let offset = ((size as f64 - cell * modules as f64) / 2.0).floor() + MARGIN as f64 * cell;
    cairo.set_source_rgb(0.0, 0.0, 0.0);
    for (index, color) in qr.to_colors().into_iter().enumerate() {
        if color == qrcode::Color::Dark {
            let (row, column) = (index / qr.width(), index % qr.width());
            cairo.rectangle(offset + column as f64 * cell, offset + row as f64 * cell, cell, cell);
        }
    }
    let _ = cairo.fill();
}
