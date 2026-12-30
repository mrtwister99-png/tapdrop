//! Okno aplikace (egui): QR párování, drag & drop, fronty, nastavení, ikona v tray.

use crate::{net, peer, state::*, sys};
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder, TrayIconEvent};

static QUITTING: AtomicBool = AtomicBool::new(false);
/// Okno je schované do tray – příkaz Visible(false) se posílá jen jednou (jinak smyčka překreslování = 100 % CPU).
static HIDDEN: AtomicBool = AtomicBool::new(false);

const ACCENT: Color32 = Color32::from_rgb(64, 88, 199);
const OK_GREEN: Color32 = Color32::from_rgb(46, 179, 101);
const CARD: Color32 = Color32::from_rgb(35, 35, 35);
const BG: Color32 = Color32::from_rgb(18, 18, 18);

pub fn run(shared: Arc<Shared>, start_hidden: bool) {
    let (w, h) = {
        let g = shared.lock();
        (g.config.win_w.clamp(760.0, 4000.0), g.config.win_h.clamp(520.0, 3000.0))
    };
    let icon = make_icon(64);
    let viewport = egui::ViewportBuilder::default()
        .with_title(sys::WINDOW_TITLE)
        .with_inner_size([w, h])
        .with_min_inner_size([760.0, 520.0])
        .with_drag_and_drop(true)
        .with_visible(!start_hidden)
        .with_icon(egui::IconData { rgba: icon.clone(), width: 64, height: 64 });
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let s2 = shared.clone();
    let res = eframe::run_native(
        "TapDrop",
        options,
        Box::new(move |cc| Ok(Box::new(TapDropApp::new(cc, s2, start_hidden)))),
    );
    if let Err(e) = res {
        tracing::error!("GUI skončilo chybou: {e}");
    }
}

fn make_icon(size: u32) -> Vec<u8> {
    let mut px = vec![0u8; (size * size * 4) as usize];
    let c = size as f32 / 2.0;
    for y in 0..size {
        for x in 0..size {
            let (dx, dy) = (x as f32 + 0.5 - c, y as f32 + 0.5 - c);
            let d = (dx * dx + dy * dy).sqrt();
            let i = ((y * size + x) * 4) as usize;
            let (r, g, b, a) = if d <= c - 1.0 {
                if d < c * 0.38 {
                    (46, 179, 101, 255)
                } else if d < c * 0.55 {
                    (64, 88, 199, 255)
                } else if d > c * 0.66 && d < c * 0.80 {
                    (204, 204, 204, 235)
                } else {
                    (64, 88, 199, 255)
                }
            } else {
                (0, 0, 0, 0)
            };
            px[i..i + 4].copy_from_slice(&[r, g, b, a]);
        }
    }
    px
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Home,
    Odhoz,
    Peers,
    History,
    Settings,
}

enum Action {
    Remove(String),
    Reveal(std::path::PathBuf),
}

struct TapDropApp {
    shared: Arc<Shared>,
    _tray: Option<TrayIcon>,
    tab: Tab,
    ip: String,
    ip_checked: Instant,
    qr: (String, Vec<bool>, usize),
    port_edit: String,
    ip_edit: String,
    status_msg: Option<(String, Instant)>,
    last_size: (f32, f32),
    last_size_change: Option<Instant>,
    odhoz_text: String,
    odhoz_remote: String,
    dir_edit: Option<String>,
    dir_edit_fresh: bool,
    pair_target: Option<String>,
    pair_ip: String,
    pair_code: String,
}

impl TapDropApp {
    fn new(cc: &eframe::CreationContext<'_>, shared: Arc<Shared>, _hidden: bool) -> Self {
        shared.set_ctx(cc.egui_ctx.clone());
        setup_style(&cc.egui_ctx);
        let tray = make_tray(&cc.egui_ctx, shared.clone());
        let (port, ipo, w, h) = {
            let g = shared.lock();
            (g.config.port.to_string(), g.config.ip_override.clone(), g.config.win_w, g.config.win_h)
        };
        let ip = net::local_ip(&shared);
        TapDropApp {
            shared,
            _tray: tray,
            tab: Tab::Home,
            ip,
            ip_checked: Instant::now(),
            qr: (String::new(), vec![], 0),
            port_edit: port,
            ip_edit: ipo,
            status_msg: None,
            last_size: (w, h),
            last_size_change: None,
            odhoz_text: String::new(),
            odhoz_remote: String::new(),
            dir_edit: None,
            dir_edit_fresh: false,
            pair_target: None,
            pair_ip: String::new(),
            pair_code: String::new(),
        }
    }

    fn reconnect(&mut self) {
        self.say("Obnovuji spojení…");
        self.shared.spawn(peer::reconnect(self.shared.clone()));
    }

    fn say(&mut self, m: impl Into<String>) {
        self.status_msg = Some((m.into(), Instant::now()));
    }
}

/// Ikonka telefonu: zelená s odškrtnutím = připojeno, šedá s pomlčkou = nepřipojeno.
fn phone_indicator(ui: &mut egui::Ui, phone: Option<String>) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(26.0, 26.0), egui::Sense::hover());
    let p = ui.painter();
    let on = phone.is_some();
    let col = if on { OK_GREEN } else { Color32::from_gray(120) };
    let body = egui::Rect::from_center_size(rect.center() - Vec2::new(2.0, 0.0), Vec2::new(12.0, 20.0));
    p.rect_stroke(body, 3.0, Stroke::new(1.6, col));
    p.line_segment([body.center_bottom() - Vec2::new(2.0, 3.0), body.center_bottom() - Vec2::new(-2.0, 3.0)], Stroke::new(1.4, col));
    status_badge(p, rect, on, col);
    let tip = match phone {
        Some(ip) => format!("Aktuálně připojeno s telefonem ({ip})"),
        None => "Telefon není připojen".to_string(),
    };
    resp.on_hover_text(tip);
}

/// Ikonka notebooku se stejným odznakem jako telefon. Vrací true po kliknutí.
fn laptop_indicator(ui: &mut egui::Ui, peers: &[(String, bool)]) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(32.0, 26.0), egui::Sense::click());
    let p = ui.painter();
    let on = peers.iter().any(|(_, online)| *online);
    let col = if on { OK_GREEN } else { Color32::from_gray(120) };
    let c = rect.center() - Vec2::new(2.0, 0.0);
    let screen = egui::Rect::from_center_size(c - Vec2::new(0.0, 2.0), Vec2::new(19.0, 13.0));
    p.rect_stroke(screen, 2.0, Stroke::new(1.6_f32, col));
    let y = screen.bottom() + 3.5;
    p.line_segment([egui::pos2(c.x - 13.0, y), egui::pos2(c.x + 13.0, y)], Stroke::new(2.2_f32, col));
    status_badge(p, rect, on, col);
    let tip = if peers.is_empty() {
        "Žádný spárovaný notebook – klikni a spáruj ho".to_string()
    } else {
        let line = |(name, online): &(String, bool)| format!("{name}: {}", if *online { "připojen" } else { "nepřipojen" });
        peers.iter().map(line).collect::<Vec<_>>().join("\n")
    };
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip).clicked()
}

/// Kulatá šipka „Obnovit spojení“; během obnovování se točí. Vrací true po kliknutí.
fn refresh_button(ui: &mut egui::Ui, busy: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(28.0, 26.0), egui::Sense::click());
    let col = if resp.hovered() || busy { Color32::WHITE } else { Color32::from_gray(180) };
    if resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, Color32::from_gray(55));
    }
    let turn = if busy {
        ui.ctx().request_repaint_after(Duration::from_millis(40));
        ui.input(|i| (i.time * 5.0) % std::f64::consts::TAU) as f32
    } else {
        0.0
    };
    let (c, r) = (rect.center(), 7.5_f32);
    let at = |a: f32, r: f32| c + Vec2::angled(a) * r;
    let end = turn + 5.0;
    let arc: Vec<egui::Pos2> = (0..=24).map(|i| at(turn + 5.0 * i as f32 / 24.0, r)).collect();
    ui.painter().add(egui::Shape::line(arc, Stroke::new(1.8_f32, col)));
    let tip = vec![at(end + 0.55, r), at(end - 0.05, r + 4.0), at(end - 0.05, r - 4.0)];
    ui.painter().add(egui::Shape::convex_polygon(tip, col, Stroke::NONE));
    let text = if busy { "Obnovuji spojení…" } else { "Obnovit spojení" };
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(text).clicked() && !busy
}

/// Odznak vpravo dole: odškrtnutí = připojeno, pomlčka = nepřipojeno.
fn status_badge(p: &egui::Painter, rect: egui::Rect, on: bool, col: Color32) {
    let c = rect.right_bottom() - Vec2::new(6.0, 6.0);
    p.circle_filled(c, 6.0, col);
    let w = Stroke::new(1.6, Color32::WHITE);
    if on {
        p.line_segment([c + Vec2::new(-3.0, 0.0), c + Vec2::new(-1.0, 2.2)], w);
        p.line_segment([c + Vec2::new(-1.0, 2.2), c + Vec2::new(3.0, -2.5)], w);
    } else {
        p.line_segment([c + Vec2::new(-3.0, 0.0), c + Vec2::new(3.0, 0.0)], w);
    }
}

fn setup_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = Color32::from_rgb(26, 26, 26);
    v.extreme_bg_color = Color32::from_rgb(18, 18, 18);
    v.widgets.noninteractive.bg_fill = CARD;
    v.selection.bg_fill = ACCENT;
    v.hyperlink_color = ACCENT;
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 8.0);
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.visuals.widgets.inactive.rounding = 6.0.into();
        s.visuals.widgets.hovered.rounding = 6.0.into();
        s.visuals.widgets.active.rounding = 6.0.into();
    });
}

fn make_tray(ctx: &egui::Context, shared: Arc<Shared>) -> Option<TrayIcon> {
    let menu = Menu::new();
    let show = MenuItem::new("Zobrazit TapDrop", true, None);
    let quit = MenuItem::new("Ukončit", true, None);
    let _ = menu.append(&show);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&quit);
    let (show_id, quit_id) = (show.id().clone(), quit.id().clone());
    let c1 = ctx.clone();
    let sh = shared.clone();
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        if e.id == show_id {
            show_window(&c1);
        } else if e.id == quit_id {
            QUITTING.store(true, Ordering::SeqCst);
            sh.save_config();
            std::process::exit(0);
        }
    }));
    let c2 = ctx.clone();
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if let TrayIconEvent::DoubleClick { .. } = e {
            show_window(&c2);
        }
    }));
    let icon = tray_icon::Icon::from_rgba(make_icon(32), 32, 32).ok()?;
    match TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip("TapDrop – běží")
        .with_icon(icon)
        .build()
    {
        Ok(t) => Some(t),
        Err(e) => {
            tracing::warn!("Tray ikona nelze vytvořit: {e}");
            None
        }
    }
}

fn show_window(ctx: &egui::Context) {
    HIDDEN.store(false, Ordering::SeqCst);
    sys::win_show();
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    ctx.request_repaint();
}

pub fn human_size(b: u64) -> String {
    const U: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

fn ago(t: u64) -> String {
    let d = now_secs().saturating_sub(t);
    match d {
        0..=59 => "právě teď".into(),
        60..=3599 => format!("před {} min", d / 60),
        3600..=86399 => format!("před {} h", d / 3600),
        _ => format!("před {} dny", d / 86400),
    }
}

fn qr_matrix(data: &str) -> (Vec<bool>, usize) {
    match qrcode::QrCode::new(data.as_bytes()) {
        Ok(c) => {
            let w = c.width();
            (c.to_colors().into_iter().map(|x| x == qrcode::Color::Dark).collect(), w)
        }
        Err(_) => (vec![], 0),
    }
}

fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none()
        .fill(CARD)
        .rounding(10.0)
        .inner_margin(egui::Margin::same(12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        });
}

impl eframe::App for TapDropApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // --- tray: zavření / minimalizace = skrýt do tray
        let (close_req, minimized, inner) = ctx.input(|i| {
            let v = i.viewport();
            (v.close_requested(), v.minimized.unwrap_or(false), v.inner_rect)
        });
        if close_req && !QUITTING.load(Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            HIDDEN.store(true, Ordering::SeqCst);
        } else if minimized {
            if !HIDDEN.swap(true, Ordering::SeqCst) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        } else if HIDDEN.load(Ordering::SeqCst) && inner.is_some() {
            // okno bylo obnoveno jinak než přes tray
            HIDDEN.store(false, Ordering::SeqCst);
        }

        // --- pamatuj velikost okna
        if let Some(r) = inner {
            let sz = (r.width().round(), r.height().round());
            if !minimized && sz.0 > 300.0 && (sz != self.last_size) {
                self.last_size = sz;
                self.last_size_change = Some(Instant::now());
            }
        }
        if let Some(t) = self.last_size_change {
            if t.elapsed() > Duration::from_millis(800) {
                {
                    let mut g = self.shared.lock();
                    g.config.win_w = self.last_size.0;
                    g.config.win_h = self.last_size.1;
                }
                self.shared.save_config();
                self.last_size_change = None;
            }
        }

        // --- IP se může změnit (přepnutí WiFi)
        if self.ip_checked.elapsed() > Duration::from_secs(5) {
            self.ip = net::local_ip(&self.shared);
            self.ip_checked = Instant::now();
        }

        // --- drag & drop souborů
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for f in dropped {
            if let Some(p) = f.path {
                if let Err(e) = self.shared.add_to_queue(&p) {
                    self.say(e);
                }
            }
        }
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());

        // --- snapshot stavu
        let (cfg, queue, received, progress, history) = {
            let g = self.shared.lock();
            (g.config.clone(), g.queue.clone(), g.received.clone(), g.progress.clone(), g.history.clone())
        };
        if HIDDEN.load(Ordering::SeqCst) {
            ctx.request_repaint_after(Duration::from_secs(5));
        } else if !progress.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(150));
        } else {
            ctx.request_repaint_after(Duration::from_secs(2));
        }

        let notice = self.shared.lock().notice.take();
        if let Some(m) = notice {
            self.say(m);
        }

        let odhoz_remote = self.shared.odhoz_text();
        if odhoz_remote != self.odhoz_remote {
            self.odhoz_remote = odhoz_remote.clone();
            self.odhoz_text = odhoz_remote;
        }

        let uri = net::pair_uri(&self.shared);
        if self.qr.0 != uri {
            let (m, w) = qr_matrix(&uri);
            self.qr = (uri.clone(), m, w);
        }

        let mut actions: Vec<Action> = vec![];

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading(RichText::new("TapDrop").color(ACCENT).strong());
                ui.add_space(12.0);
                ui.label(RichText::new("• Běží").color(OK_GREEN).strong());
                ui.label(RichText::new(format!("{}:{}", self.ip, cfg.port)).monospace());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.selectable_value(&mut self.tab, Tab::Settings, "Nastavení");
                    ui.selectable_value(&mut self.tab, Tab::History, "Historie");
                    ui.selectable_value(&mut self.tab, Tab::Peers, "Notebooky");
                    ui.selectable_value(&mut self.tab, Tab::Odhoz, "Odhoz");
                    ui.selectable_value(&mut self.tab, Tab::Home, "Přehled");
                    let peers: Vec<(String, bool)> =
                        cfg.peers.iter().map(|p| (p.name.clone(), self.shared.peer_state(&p.id) == PeerState::Online)).collect();
                    if laptop_indicator(ui, &peers) {
                        self.tab = Tab::Peers;
                    }
                    phone_indicator(ui, self.shared.connected_phone());
                    let busy = self.shared.lock().reconnecting;
                    if refresh_button(ui, busy) {
                        self.reconnect();
                    }
                });
            });
            ui.add_space(6.0);
        });

        if let Some((m, t)) = &self.status_msg {
            if t.elapsed() > Duration::from_secs(if m.len() > 80 { 12 } else { 6 }) {
                self.status_msg = None;
            } else {
                let m = m.clone();
                egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
                    ui.label(RichText::new(m).color(Color32::from_rgb(240, 180, 80)));
                });
            }
        }

        egui::SidePanel::left("pair").exact_width(300.0).show(ctx, |ui| {
            ui.add_space(8.0);
            ui.label(RichText::new("Spárování s telefonem").strong().size(16.0));
            ui.label("V aplikaci TapDrop stiskni „Spárovat s notebookem“ a naskenuj kód.");
            ui.add_space(4.0);
            let side = ui.available_width().min(270.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), egui::Sense::hover());
            let p = ui.painter_at(rect);
            p.rect_filled(rect, 8.0, Color32::WHITE);
            let (_, m, n) = (&self.qr.0, &self.qr.1, self.qr.2);
            if n > 0 {
                let quiet = 2.0;
                let cell = side / (n as f32 + quiet * 2.0);
                for y in 0..n {
                    for x in 0..n {
                        if m[y * n + x] {
                            let r = egui::Rect::from_min_size(
                                rect.min + Vec2::new((x as f32 + quiet) * cell, (y as f32 + quiet) * cell),
                                Vec2::splat(cell.ceil()),
                            );
                            p.rect_filled(r, 0.0, Color32::BLACK);
                        }
                    }
                }
            }
            ui.add_space(6.0);
            card(ui, |ui| {
                kv(ui, ctx, "NOTEBOOK_ID", &cfg.notebook_id);
                kv(ui, ctx, "TOKEN", &cfg.token);
                kv(ui, ctx, "IP", &self.ip);
                kv(ui, ctx, "Port", &cfg.port.to_string());
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            Tab::Home => self.home(ui, ctx, hovering, &cfg, &queue, &received, &progress, &mut actions),
            Tab::Odhoz => self.odhoz_tab(ui, ctx, &cfg),
            Tab::Peers => self.peers_tab(ui, &cfg),
            Tab::History => self.history_tab(ui, &history),
            Tab::Settings => self.settings(ui, &cfg),
        });

        for a in actions {
            match a {
                Action::Remove(id) => {
                    self.shared.lock().queue.retain(|q| q.id != id);
                    self.shared.save_queue();
                }
                Action::Reveal(p) => sys::reveal(&p),
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        {
            let mut g = self.shared.lock();
            g.config.win_w = self.last_size.0;
            g.config.win_h = self.last_size.1;
        }
        self.shared.save_config();
    }
}

fn kv(ui: &mut egui::Ui, ctx: &egui::Context, k: &str, v: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(k).weak().small());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("Kopírovat").clicked() {
                ctx.copy_text(v.to_string());
            }
            ui.label(RichText::new(v).monospace().size(12.0));
        });
    });
}

impl TapDropApp {
    #[allow(clippy::too_many_arguments)]
    fn home(
        &mut self,
        ui: &mut egui::Ui,
        _ctx: &egui::Context,
        hovering: bool,
        cfg: &Config,
        queue: &[QueueItem],
        received: &[Received],
        progress: &std::collections::HashMap<String, Progress>,
        actions: &mut Vec<Action>,
    ) {
        // drop zóna
        let h = 130.0;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), egui::Sense::click());
        let col = if hovering { OK_GREEN } else { ACCENT };
        ui.painter().rect_filled(rect, 14.0, if hovering { Color32::from_rgb(28, 50, 40) } else { CARD });
        ui.painter().rect_stroke(rect, 14.0, Stroke::new(2.0_f32, col));
        ui.painter().text(
            rect.center() - Vec2::new(0.0, 14.0),
            egui::Align2::CENTER_CENTER,
            "Přetáhni sem soubory",
            egui::FontId::proportional(22.0),
            Color32::WHITE,
        );
        ui.painter().text(
            rect.center() + Vec2::new(0.0, 18.0),
            egui::Align2::CENTER_CENTER,
            "nebo klikni a vyber je · odejdou až po kliknutí na Odeslat",
            egui::FontId::proportional(14.0),
            Color32::GRAY,
        );
        if resp.clicked() {
            let mut d = rfd::FileDialog::new().set_title("Vyber soubory k odeslání");
            if let Some(f) = &cfg.last_folder {
                d = d.set_directory(f);
            }
            if let Some(files) = d.pick_files() {
                for f in files {
                    if let Err(e) = self.shared.add_to_queue(&f) {
                        self.say(e);
                    }
                }
            }
        }

        ui.add_space(6.0);
        ui.columns(2, |cols| {
            // --- čeká na stažení
            let ui = &mut cols[0];
            ui.label(RichText::new(format!("Soubory k odeslání ({})", queue.len())).strong().size(16.0));
            let unsent = queue.iter().filter(|q| !q.ready && q.sending.is_none()).count();
            if unsent > 0 {
                let btn = egui::Button::new(RichText::new(format!("Odeslat do telefonu ({unsent})")).color(Color32::WHITE).strong())
                    .fill(ACCENT);
                if ui.add_sized([ui.available_width(), 36.0], btn).clicked() {
                    self.shared.send_queue();
                }
                for p in &cfg.peers {
                    let on = self.shared.peer_state(&p.id) == PeerState::Online;
                    if !on {
                        self.offline_button(ui, &p.name);
                        continue;
                    }
                    let text = format!("Odeslat do {} ({unsent})", p.name);
                    let btn = egui::Button::new(RichText::new(text).color(Color32::WHITE).strong()).fill(OK_GREEN.gamma_multiply(0.75));
                    if wide_button(ui, true, btn) {
                        self.shared.spawn(peer::send_queue(self.shared.clone(), p.id.clone()));
                    }
                }
            }
            egui::ScrollArea::vertical().id_salt("q").show(ui, |ui| {
                if queue.is_empty() {
                    empty_state(ui, "Fronta je prázdná", "Přetáhni sem soubory a klikni na „Odeslat“.");
                }
                for q in queue {
                    card(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&q.name).strong());
                                let state = match &q.sending {
                                    Some(n) => format!("odesílá se do {n}"),
                                    None if q.ready => "čeká na telefon".into(),
                                    None => "neodesláno".into(),
                                };
                                ui.label(RichText::new(format!("{} · {state}", human_size(q.size))).weak().small());
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("Odebrat").clicked() {
                                    actions.push(Action::Remove(q.id.clone()));
                                }
                            });
                        });
                        if let Some(p) = progress.get(&format!("down-{}", q.id)) {
                            bar(ui, p);
                        }
                    });
                }
            });

            // --- přijato
            let ui = &mut cols[1];
            ui.label(RichText::new("Přijato").strong().size(16.0));
            egui::ScrollArea::vertical().id_salt("r").show(ui, |ui| {
                let uploads: Vec<&Progress> = progress.values().filter(|p| p.upload).collect();
                if received.is_empty() && uploads.is_empty() {
                    empty_state(ui, "Zatím nic nepřišlo", "V telefonu nebo na druhém notebooku vyber soubor a pošli ho sem.");
                }
                for p in uploads {
                    card(ui, |ui| {
                        ui.label(RichText::new(&p.name).strong());
                        bar(ui, p);
                    });
                }
                for r in received.iter().take(100) {
                    card(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&r.name).strong());
                                ui.label(RichText::new(format!("{} · {} · z {}", human_size(r.size), ago(r.time), r.peer.as_deref().unwrap_or("telefonu"))).weak().small());
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("Zobrazit").clicked() {
                                    actions.push(Action::Reveal(r.path.clone()));
                                }
                            });
                        });
                    });
                }
            });
        });
    }

    fn odhoz_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, cfg: &Config) {
        ui.label(RichText::new("Odhoz").strong().size(18.0));
        ui.label(RichText::new("Telefon si text načte sám tlačítkem. Na druhý notebook ho pošleš tlačítkem dole (přepíše tam původní text).").color(Color32::GRAY));
        ui.add_space(8.0);

        let response = ui.add_sized(
            [ui.available_width(), (ui.available_height() - 58.0 - 44.0 * cfg.peers.len() as f32).max(120.0)],
            egui::TextEdit::multiline(&mut self.odhoz_text)
                .desired_rows(16)
                .hint_text("Sem napiš text…"),
        );
        if response.changed() {
            let normalized = normalize_odhoz_text(&self.odhoz_text);
            let was_limited = normalized.len() != self.odhoz_text.len();
            self.odhoz_text = normalized;
            self.shared.set_odhoz_text(self.odhoz_text.clone());
            self.odhoz_remote = self.odhoz_text.clone();
            if was_limited {
                self.say("Text byl omezen na 1 MiB.");
            }
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.add_sized([ui.available_width(), 44.0], egui::Button::new("Zkopírovat vše")).clicked() {
                ctx.copy_text(self.odhoz_text.clone());
                self.say("Text zkopírován");
            }
        });
        for p in &cfg.peers {
            let on = self.shared.peer_state(&p.id) == PeerState::Online;
            if !on {
                self.offline_button(ui, &p.name);
                continue;
            }
            let btn = egui::Button::new(RichText::new(format!("Odeslat text do {}", p.name)).color(Color32::WHITE)).fill(ACCENT);
            if wide_button(ui, true, btn) {
                let (s, id, name, text) = (self.shared.clone(), p.id.clone(), p.name.clone(), self.odhoz_text.clone());
                self.shared.spawn(async move {
                    match peer::send_text(&s, &id, &text).await {
                        Ok(()) => s.notify(format!("Text odeslán do {name}")),
                        Err(e) => s.notify(format!("Text se nepodařilo odeslat – {e}")),
                    }
                });
            }
        }
    }

    /// Místo tlačítka Odeslat, když notebook není připojen.
    fn offline_button(&mut self, ui: &mut egui::Ui, name: &str) {
        let busy = self.shared.lock().reconnecting;
        let text = if busy { format!("Hledám {name}…") } else { format!("{name} není připojen – obnovit spojení") };
        if wide_button(ui, !busy, egui::Button::new(text)) {
            self.reconnect();
        }
    }

    fn peers_tab(&mut self, ui: &mut egui::Ui, cfg: &Config) {
        // kód platí jen dokud je opravdu vidět
        let (code, mut found) = {
            let mut g = self.shared.lock();
            let code = if HIDDEN.load(Ordering::SeqCst) { String::new() } else { g.pin.show() };
            (code, g.found.clone().into_iter().collect::<Vec<_>>())
        };
        found.retain(|(id, _)| !cfg.peers.iter().any(|p| p.id == *id && self.shared.peer_state(id) != PeerState::Rejected));
        found.sort_by(|a, b| a.1.name.cmp(&b.1.name));

        egui::ScrollArea::vertical().id_salt("p").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Notebooky").strong().size(18.0));
                let busy = self.shared.lock().reconnecting;
                let text = if busy { "Obnovuji spojení…" } else { "Obnovit spojení" };
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(!busy, egui::Button::new(text)).clicked() {
                        self.reconnect();
                    }
                });
            });
            for p in &cfg.peers {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (txt, col) = match self.shared.peer_state(&p.id) {
                            PeerState::Online => ("• připojen", OK_GREEN),
                            PeerState::Offline => ("• nepřipojen", Color32::GRAY),
                            PeerState::Rejected => ("• párování na druhé straně zrušeno", Color32::from_rgb(240, 180, 80)),
                        };
                        ui.label(RichText::new(&p.name).strong());
                        ui.label(RichText::new(txt).color(col));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Odebrat").clicked() {
                                self.shared.remove_peer(&p.id);
                            }
                            ui.label(RichText::new(&p.host).monospace().weak());
                        });
                    });
                });
            }

            card(ui, |ui| {
                ui.label(RichText::new("Kód tohoto notebooku").strong());
                ui.label(RichText::new(&code).monospace().size(34.0).color(Color32::WHITE));
                ui.label(RichText::new("Opiš ho na druhém notebooku. Stačí spárovat z jedné strany, posílat pak jde oběma směry.").color(Color32::GRAY));
            });

            card(ui, |ui| {
                ui.label(RichText::new("Připojit druhý notebook").strong());
                ui.label(RichText::new("1. Na druhém notebooku otevři TapDrop a záložku Notebooky.  2. Vyber ho tady.  3. Napiš jeho kód.").color(Color32::GRAY));
                if found.is_empty() {
                    ui.label(RichText::new("Zatím jsem v síti žádný další nenašel – můžeš zadat jeho IP (je nahoře v jeho okně).").color(Color32::GRAY));
                }
                for (id, f) in &found {
                    let text = format!("{}  ({})", f.name, f.hosts[0]);
                    if ui.radio(self.pair_target.as_ref() == Some(id), text).clicked() {
                        self.pair_target = Some(id.clone());
                        self.pair_ip.clear();
                    }
                }
                ui.horizontal(|ui| {
                    ui.label("IP:");
                    let ip = ui.add(egui::TextEdit::singleline(&mut self.pair_ip).desired_width(150.0).hint_text("jen když není v seznamu"));
                    if ip.changed() {
                        self.pair_target = None;
                    }
                    ui.label("Kód:");
                    ui.add(egui::TextEdit::singleline(&mut self.pair_code).desired_width(80.0).hint_text("6 číslic"));
                    if ui.add(egui::Button::new(RichText::new("Spárovat").color(Color32::WHITE)).fill(ACCENT)).clicked() {
                        let code: String = self.pair_code.chars().filter(|c| c.is_ascii_digit()).collect();
                        let picked = found.iter().find(|(id, _)| self.pair_target.as_ref() == Some(id));
                        let ip = self.pair_ip.trim();
                        let target = match picked {
                            Some((_, f)) => Some((f.hosts.clone(), f.port)),
                            None if ip.is_empty() => None,
                            None => match ip.split_once(':') {
                                Some((h, p)) => p.parse().ok().map(|p| (vec![h.to_string()], p)),
                                None => Some((vec![ip.to_string()], DEFAULT_PORT)),
                            },
                        };
                        match target {
                            None => self.say("Nejdřív vyber notebook ze seznamu, nebo napiš jeho IP."),
                            Some(_) if code.len() != 6 => self.say("Kód má 6 číslic."),
                            Some((hosts, port)) => {
                                self.pair_code.clear();
                                self.say("Páruju…");
                                let s = self.shared.clone();
                                self.shared.spawn(async move {
                                    match peer::pair(&s, hosts, port, &code).await {
                                        Ok(name) => s.notify(format!("Spárováno s notebookem {name}")),
                                        Err(e) => s.notify(e),
                                    }
                                });
                            }
                        }
                    }
                });
            });
        });
    }

    fn history_tab(&mut self, ui: &mut egui::Ui, history: &[HistoryEntry]) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Historie přenosů ({})", history.len())).strong().size(18.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Vymazat historii").clicked() {
                    self.shared.clear_history();
                }
            });
        });
        egui::ScrollArea::vertical().id_salt("h").show(ui, |ui| {
            if history.is_empty() {
                empty_state(ui, "Historie je prázdná", "Zde uvidíš všechny odeslané i přijaté soubory.");
            }
            for h in history {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        let who = h.peer.as_deref().unwrap_or("telefonu");
                        let (txt, col) = if h.from_phone { (format!("↓ z {who}"), OK_GREEN) } else { (format!("↑ do {who}"), ACCENT) };
                        ui.label(RichText::new(txt).color(col).strong());
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&h.name).strong());
                            ui.label(RichText::new(format!("{} · {}", human_size(h.size), ago(h.time))).weak().small());
                        });
                    });
                });
            }
        });
    }

    fn settings(&mut self, ui: &mut egui::Ui, cfg: &Config) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.label(RichText::new("Nastavení").strong().size(18.0));
            card(ui, |ui| {
                ui.label(RichText::new("Složka pro přijaté soubory").strong());
                if let Some(buf) = self.dir_edit.as_mut() {
                    let id = egui::Id::new("dir_edit");
                    let out = egui::TextEdit::singleline(buf)
                        .id(id)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(f32::INFINITY)
                        .show(ui);
                    if self.dir_edit_fresh {
                        // celá cesta rovnou označená
                        out.response.request_focus();
                        let mut st = out.state.clone();
                        let end = buf.chars().count();
                        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(end),
                        )));
                        st.store(ui.ctx(), id);
                        self.dir_edit_fresh = false;
                    }
                    let enter = out.response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                    let mut save = enter;
                    let mut cancel = esc;
                    ui.horizontal(|ui| {
                        if ui.button("Uložit").clicked() {
                            save = true;
                        }
                        if ui.button("Zrušit").clicked() {
                            cancel = true;
                        }
                    });
                    if save {
                        let d = std::path::PathBuf::from(buf.trim());
                        if d.as_os_str().is_empty() {
                            self.say("Cesta je prázdná");
                        } else if let Err(e) = std::fs::create_dir_all(&d) {
                            self.say(format!("Složku nelze vytvořit: {e}"));
                        } else {
                            self.shared.lock().config.download_dir = d;
                            self.shared.save_config();
                            self.dir_edit = None;
                        }
                    } else if cancel {
                        self.dir_edit = None;
                    }
                } else {
                    ui.label(RichText::new(cfg.download_dir.display().to_string()).monospace());
                }
                ui.horizontal(|ui| {
                    if ui.button("Upravit").clicked() {
                        self.dir_edit = Some(cfg.download_dir.display().to_string());
                        self.dir_edit_fresh = true;
                    }
                    if ui.button("Změnit…").clicked() {
                        if let Some(d) = rfd::FileDialog::new().set_directory(&cfg.download_dir).pick_folder() {
                            let _ = std::fs::create_dir_all(&d);
                            self.shared.lock().config.download_dir = d;
                            self.shared.save_config();
                        }
                    }
                    if ui.button("Otevřít složku").clicked() {
                        sys::open_dir(&cfg.download_dir);
                    }
                });
            });
            card(ui, |ui| {
                ui.label(RichText::new("Síť").strong());
                ui.horizontal(|ui| {
                    ui.label("Port:");
                    ui.add(egui::TextEdit::singleline(&mut self.port_edit).desired_width(70.0));
                    ui.label("IP (prázdné = automaticky):");
                    ui.add(egui::TextEdit::singleline(&mut self.ip_edit).desired_width(130.0));
                    if ui.button("Uložit").clicked() {
                        match self.port_edit.trim().parse::<u16>() {
                            Ok(p) if p >= 1024 => {
                                {
                                    let mut g = self.shared.lock();
                                    g.config.port = p;
                                    g.config.ip_override = self.ip_edit.trim().to_string();
                                }
                                self.shared.save_config();
                                self.say("Uloženo. Změna portu se projeví po restartu programu (a je nutné telefon spárovat znovu).");
                            }
                            _ => self.say("Port musí být číslo 1024–65535."),
                        }
                    }
                });
                ui.label(RichText::new("Při prvním spuštění povol TapDrop ve Windows Firewallu pro soukromé sítě.").weak().small());
            });
            card(ui, |ui| {
                ui.label(RichText::new("Systém").strong());
                let mut auto = cfg.autostart;
                if ui.checkbox(&mut auto, "Spouštět při startu Windows (do tray)").changed() {
                    self.shared.lock().config.autostart = auto;
                    self.shared.save_config();
                    sys::set_autostart(auto);
                }
                ui.label(RichText::new("Zavření okna program jen skryje do lišty u hodin. Ukončit lze z menu ikony.").weak().small());
                if ui.button("Otevřít složku s logy").clicked() {
                    sys::open_dir(&self.shared.dir.join("logs"));
                }
            });
            card(ui, |ui| {
                ui.label(RichText::new("Bezpečnost a fronta").strong());
                ui.horizontal(|ui| {
                    if ui.button("Vygenerovat nový token").clicked() {
                        let yes = rfd::MessageDialog::new()
                            .set_title("TapDrop")
                            .set_description("Nový token zneplatní stávající spárování. Telefon bude nutné spárovat znovu. Pokračovat?")
                            .set_buttons(rfd::MessageButtons::YesNo)
                            .show();
                        if yes == rfd::MessageDialogResult::Yes {
                            self.shared.regenerate_token();
                        }
                    }
                    if ui.button("Vyčistit frontu").clicked() {
                        self.shared.clear_queue();
                    }
                });
            });
        });
    }
}

fn wide_button(ui: &mut egui::Ui, enabled: bool, btn: egui::Button<'_>) -> bool {
    let size = [ui.available_width(), 36.0];
    ui.add_enabled_ui(enabled, |ui| ui.add_sized(size, btn.truncate()).clicked()).inner
}

fn bar(ui: &mut egui::Ui, p: &Progress) {
    let f = if p.total > 0 { (p.done as f32 / p.total as f32).clamp(0.0, 1.0) } else { 0.0 };
    ui.add(egui::ProgressBar::new(f).show_percentage().animate(true));
    ui.label(RichText::new(format!("{} / {}", human_size(p.done), human_size(p.total))).weak().small());
}

fn empty_state(ui: &mut egui::Ui, title: &str, text: &str) {
    ui.add_space(20.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(title).size(16.0).color(Color32::GRAY));
        ui.label(RichText::new(text).weak().small());
    });
}

fn normalize_odhoz_text(text: &str) -> String {
    if text.len() <= 1_048_576 {
        return text.to_string();
    }
    let mut end = 1_048_576;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

#[cfg(test)]
mod odhoz_ui_tests {
    use super::*;

    #[test]
    fn setup_style_keeps_dark_theme_when_system_is_light() {
        let ctx = egui::Context::default();
        let input = egui::RawInput { system_theme: Some(egui::Theme::Light), ..Default::default() };
        let _ = ctx.run(input, |ctx| setup_style(ctx));
        assert_eq!(ctx.theme(), egui::Theme::Dark);
    }

    #[test]
    fn odhoz_text_limit_truncates_utf8_at_boundary() {
        let text = "a".repeat(1_048_575) + "š";
        let normalized = normalize_odhoz_text(&text);
        assert!(normalized.len() <= 1_048_576);
        assert!(normalized.is_char_boundary(normalized.len()));
    }
}
