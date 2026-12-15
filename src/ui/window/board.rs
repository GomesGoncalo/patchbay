//! The two columns of cards and the wires between them.

use super::*;

impl App {
    /// A card was clicked, or something was dropped on it.
    pub(super) fn choose(&self, end: End) {
        // A camera cannot be previewed and wired at the same time.
        let (picked, preview) = {
            let mut state = self.state.borrow_mut();
            (state.picked.take(), state.preview.take())
        };
        drop(preview);
        match picked {
            None => {
                let mut state = self.state.borrow_mut();
                state.picked = Some(end);
                state.selected = None;
            }
            Some(first) if first == end => {}
            Some(first) => match model::join(&first, &end) {
                Ok(route) => self.add_wire(route),
                Err(e) => self.toast(&e.to_string()),
            },
        }
        self.refresh();
    }

    pub(super) fn add_wire(&self, route: Route) {
        let (check, connected, consequence) = {
            let state = self.state.borrow();
            (
                state.config.pipeline.clone().add(route.clone()),
                // While reconnecting, a new wire starts as soon as the link
                // is back, so it needs permission now.
                matches!(
                    state.snapshot.connection,
                    Connection::Connected | Connection::Reconnecting(_)
                ),
                model::consequence(&route, &state.snapshot),
            )
        };
        if let Err(e) = check {
            self.toast(&e.to_string());
            return;
        }
        let app = self.clone();
        let route_added = route.clone();
        let add = move || {
            let added = app.state.borrow_mut().config.pipeline.add(route.clone());
            match added {
                Ok(()) => {
                    app.state.borrow_mut().selected = Some(route.clone());
                    app.pipeline_changed();
                }
                Err(e) => app.toast(&e.to_string()),
            }
        };
        // While disconnected nothing happens yet; permission is asked on connect.
        if connected && model::touches_other_computer(&route_added) {
            self.ask_permission("Allow this on the other computer?", &consequence, add);
        } else {
            add();
        }
    }

    /// Swaps the selected wire for the same two speakers wired the other way.
    pub(super) fn reverse_wire(&self) {
        let swapped = {
            let mut state = self.state.borrow_mut();
            let Some((old, new)) = state
                .selected
                .clone()
                .and_then(|old| Some((old.clone(), old.reversed()?)))
            else {
                return;
            };
            let swapped = state.config.pipeline.replace(&old, new.clone());
            if swapped {
                state.selected = Some(new);
            }
            swapped
        };
        if swapped {
            self.pipeline_changed();
        } else {
            self.toast("That wire already exists");
        }
    }

    /// Rebuilds the cards if they have changed.
    pub(super) fn show_cards(&self) {
        let columns = {
            let state = self.state.borrow();
            [(Side::Here, 0), (Side::There, 1)].map(|(side, i)| {
                model::column(
                    side,
                    &state.snapshot,
                    &state.config.pipeline,
                    &state.prefs,
                    state.show_hidden[i],
                )
            })
        };
        for (i, column) in columns.iter().enumerate() {
            let button = &self.widgets.unhide[i];
            button.set_visible(column.hidden > 0);
            button.set_label(&if self.state.borrow().show_hidden[i] {
                "Stop showing hidden".to_owned()
            } else {
                format!("Show {} hidden", column.hidden)
            });
        }
        // Rebuilding cards would cancel a drag, so only do it when they change.
        if self.state.borrow().shown == columns {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            state.cards.clear();
            state.headings.clear();
        }
        for ((side, container), column) in [
            (Side::Here, &self.widgets.here),
            (Side::There, &self.widgets.there),
        ]
        .into_iter()
        .zip(&columns)
        {
            while let Some(child) = container.first_child() {
                container.remove(&child);
            }
            for (kind, ports) in &column.sections {
                let collapsed = column.collapsed.contains(kind);
                let heading = self.heading(side, *kind, collapsed);
                container.append(&heading);
                self.state
                    .borrow_mut()
                    .headings
                    .insert((side, *kind), heading);
                if collapsed {
                    continue;
                }
                for port in ports {
                    let card = self.card(port);
                    container.append(&card);
                    self.state.borrow_mut().cards.insert(port.end.clone(), card);
                }
            }
        }
        self.state.borrow_mut().shown = columns;
    }

    /// The title of a group, which collapses or expands it when clicked.
    fn heading(&self, side: Side, kind: Kind, collapsed: bool) -> gtk::Button {
        let arrow = gtk::Image::from_icon_name(if collapsed {
            "pan-end-symbolic"
        } else {
            "pan-down-symbolic"
        });
        let title = gtk::Label::new(Some(model::heading(kind)));
        title.add_css_class("heading");
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        content.append(&arrow);
        content.append(&title);
        let heading = gtk::Button::new();
        heading.set_child(Some(&content));
        heading.set_margin_top(6);
        heading.add_css_class("flat");
        heading.add_css_class("section");
        heading.add_css_class("dim-label");
        heading.set_tooltip_text(Some(if collapsed { "Expand" } else { "Collapse" }));

        let app = self.clone();
        heading.connect_clicked(move |_| app.set_collapsed(side, kind, !collapsed));
        heading
    }

    pub(super) fn card(&self, port: &Port) -> gtk::Button {
        let title = gtk::Label::new(Some(&port.title));
        title.set_wrap(true);
        title.set_max_width_chars(30);
        let detail = gtk::Label::new(Some(port.detail));
        detail.add_css_class("dim-label");
        detail.add_css_class("caption");
        let content = gtk::Box::new(gtk::Orientation::Vertical, 2);
        content.append(&title);
        content.append(&detail);
        let card = gtk::Button::new();
        card.set_child(Some(&content));
        card.add_css_class("card");
        card.add_css_class("port");

        let app = self.clone();
        let end = port.end.clone();
        card.connect_clicked(move |_| app.choose(end.clone()));

        let drag = gtk::DragSource::new();
        drag.set_propagation_phase(gtk::PropagationPhase::Capture);
        drag.set_actions(gdk::DragAction::LINK);
        drag.connect_prepare(|_, _, _| Some(gdk::ContentProvider::for_value(&"wire".to_value())));
        let app = self.clone();
        let end = port.end.clone();
        drag.connect_drag_begin(move |_, _| {
            {
                let mut state = app.state.borrow_mut();
                state.picked = Some(end.clone());
                state.selected = None;
            }
            app.highlight();
        });
        let app = self.clone();
        drag.connect_drag_end(move |_, _, _| {
            {
                let mut state = app.state.borrow_mut();
                state.picked = None;
                state.pointer = None;
            }
            app.refresh();
        });
        card.add_controller(drag);

        let drop = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::LINK);
        let app = self.clone();
        let end = port.end.clone();
        drop.connect_drop(move |_, _, _, _| {
            app.state.borrow_mut().pointer = None;
            app.choose(end.clone());
            true
        });
        card.add_controller(drop);
        card
    }

    /// While a wire is being drawn, shows where it can go.
    pub(super) fn highlight(&self) {
        let state = self.state.borrow();
        for (end, card) in &state.cards {
            for class in ["picked", "compatible", "incompatible"] {
                card.remove_css_class(class);
            }
            if let Some(picked) = &state.picked {
                card.add_css_class(if picked == end {
                    "picked"
                } else if model::join(picked, end).is_ok() {
                    "compatible"
                } else {
                    "incompatible"
                });
            }
        }
    }

    /// Vertical centre of a card in canvas coordinates, or of its group's
    /// heading while that is collapsed.
    pub(super) fn height_of(&self, state: &State, end: &End) -> Option<f64> {
        let card = state
            .cards
            .get(end)
            .or_else(|| state.headings.get(&(end.side(), end.kind())))?;
        let middle = gtk::graphene::Point::new(0.0, card.height() as f32 / 2.0);
        let point = card.compute_point(&self.widgets.canvas, &middle)?;
        Some(f64::from(point.y()))
    }

    /// The curve of a wire, from its source to its destination.
    pub(super) fn curve(&self, state: &State, route: &Route, width: f64) -> Option<Curve> {
        let from = End::From(route.outlet());
        let to = End::To(route.inlet());
        let (from_y, to_y) = (self.height_of(state, &from)?, self.height_of(state, &to)?);
        let edge = |end: &End| match end.side() {
            Side::Here => 0.0,
            Side::There => width,
        };
        Some(if from.side() == to.side() {
            // Both ends in one column: bulge out into the gap and come back.
            let bulge = match from.side() {
                Side::Here => width * 0.4,
                Side::There => width * 0.6,
            };
            Curve::looped((edge(&from), from_y), (edge(&to), to_y), bulge)
        } else {
            Curve::across((edge(&from), from_y), (edge(&to), to_y))
        })
    }

    pub(super) fn draw(&self, cr: &cairo::Context, width: f64) {
        let state = self.state.borrow();
        for route in state.config.pipeline.routes() {
            let Some(curve) = self.curve(&state, route, width) else {
                continue;
            };
            let status = state.snapshot.routes.iter().find(|(r, _)| r == route);
            let (red, green, blue) = match status.map(|(_, s)| s) {
                Some(Status::Running) => (0.18, 0.76, 0.49),
                Some(Status::Starting) => (0.96, 0.76, 0.07),
                Some(Status::Failed(_)) => (0.88, 0.11, 0.14),
                Some(Status::Stopped) | None => (0.55, 0.55, 0.55),
            };
            cr.set_source_rgb(red, green, blue);
            let selected = state.selected.as_ref() == Some(route);
            cr.set_line_width(if selected { 6.0 } else { 3.0 });
            // A muted wire is dashed.
            if state.config.pipeline.settings(route).muted {
                cr.set_dash(&[10.0, 7.0], 0.0);
            }
            trace(cr, curve);
            // Failing to paint a frame is harmless; the next one retries.
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
            arrow_head(cr, curve, End::To(route.inlet()).side());
        }
        // Drawn after all the wires, so no wire crosses out another's numbers.
        for route in state.config.pipeline.routes() {
            if let Some(curve) = self.curve(&state, route, width)
                && let Some(rates) = state.meter.rates(route)
            {
                label(cr, curve.point(0.5), &stats::short(route, &rates));
            }
        }

        if let (Some(picked), Some((x, y))) = (&state.picked, state.pointer)
            && let Some(start) = self.height_of(&state, picked)
        {
            let start_x = match picked.side() {
                Side::Here => 0.0,
                Side::There => width,
            };
            cr.set_source_rgb(0.21, 0.52, 0.89);
            cr.set_line_width(2.0);
            cr.set_dash(&[6.0, 4.0], 0.0);
            cr.move_to(start_x, start);
            cr.line_to(x, y);
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
        }
    }
}

/// Small text on a pill, readable on light and dark themes alike.
fn label(cr: &cairo::Context, (x, y): (f64, f64), text: &str) {
    cr.set_font_size(11.0);
    // Without a measurement there is nowhere to put it; try again next frame.
    let Ok(size) = cr.text_extents(text) else {
        return;
    };
    let (width, height) = (size.width() + 12.0, 18.0);
    let (left, top, radius) = (x - width / 2.0, y - height / 2.0, height / 2.0);
    cr.new_sub_path();
    cr.arc(
        left + width - radius,
        top + radius,
        radius,
        -FRAC_PI_2,
        FRAC_PI_2,
    );
    cr.arc(
        left + radius,
        top + radius,
        radius,
        FRAC_PI_2,
        3.0 * FRAC_PI_2,
    );
    cr.close_path();
    cr.set_source_rgba(0.15, 0.15, 0.17, 0.85);
    let _ = cr.fill();
    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.move_to(left + 6.0, top + 13.0);
    let _ = cr.show_text(text);
}

fn trace(cr: &cairo::Context, curve: Curve) {
    let [start, first, second, end] = curve.points;
    cr.move_to(start.0, start.1);
    cr.curve_to(first.0, first.1, second.0, second.1, end.0, end.1);
}

/// A triangle at the destination end, pointing into its column.
fn arrow_head(cr: &cairo::Context, curve: Curve, destination: Side) {
    let [.., (x, y)] = curve.points;
    let back = match destination {
        Side::Here => 12.0,
        Side::There => -12.0,
    };
    cr.move_to(x, y);
    cr.line_to(x + back, y - 7.0);
    cr.line_to(x + back, y + 7.0);
    cr.close_path();
    let _ = cr.fill();
}
