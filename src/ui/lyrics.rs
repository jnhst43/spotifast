//! The words of the playing track, in a side panel that follows the song.

use egui::{Align, Color32, Frame, Layout, Margin, Rect, Sense, UiBuilder, pos2, vec2};

use crate::app::{App, NowPlaying};
use crate::i18n::{gettext, ngettext, pgettext};
use crate::model::{Action, Loadable, LyricsPosition, Page};
use crate::theme::{self, Icon};

use super::widgets;

const LINE_SIZE: f32 = 19.0;
/// How much the words being sung rise and glow in the panel, as a share of
/// how much they do in full screen.
const PANEL_MOTION: f32 = 0.6;
const LINE_GAP: f32 = 10.0;
/// The gap between lines in full screen, as a share of their letters' size:
/// wider than the panel's.
const FULLSCREEN_LINE_GAP: f32 = 0.8;
/// Where the line being sung sits, as a fraction of the visible lyrics from
/// the top: high up, so the lines to come fill most of the view.
const SUNG_LINE_AT: f32 = 0.2;
/// Where it sits in full screen: a little above the middle, as Spicy Lyrics
/// has it, the lines already sung above it and those to come below.
const FULLSCREEN_SUNG_LINE_AT: f32 = 0.42;

/// How far the top of a `line_height` row sits from the top of the view when
/// it is scrolled to where a sung line sits, `at` of the way down. A row too
/// tall to rise that far sits at the top instead.
fn above_sung_line(viewport: f32, at: f32, line_height: f32) -> f32 {
    (viewport * at - line_height / 2.0).max(0.0)
}

/// Scrolls so the middle of `line` sits `at` of the way down the visible
/// lyrics.
fn show_sung_line(
    ui: &egui::Ui,
    line: Rect,
    at: f32,
    animation: Option<egui::style::ScrollAnimation>,
) {
    let above = above_sung_line(ui.clip_rect().height(), at, line.height());
    let target = Rect::from_min_max(pos2(line.left(), line.top() - above), line.max);
    match animation {
        Some(animation) => ui.scroll_to_rect_animation(target, Some(Align::Min), animation),
        None => ui.scroll_to_rect(target, Some(Align::Min)),
    }
}

fn lyrics_position(
    synced: bool,
    active: Option<usize>,
    position_ms: u32,
    duration_ms: u32,
) -> LyricsPosition {
    if synced {
        LyricsPosition::Line(active)
    } else {
        LyricsPosition::Clock {
            position_ms,
            duration_ms,
        }
    }
}

/// Target vertical coordinate to centre for untimed lyrics at `position_ms`
/// within `duration_ms`, clamped to the reachable scroll range. Returns `None`
/// when the lyrics already fit inside the viewport or duration is zero.
fn unsynced_scroll_center(
    content_top: f32,
    content_height: f32,
    viewport_height: f32,
    position_ms: u32,
    duration_ms: u32,
) -> Option<f32> {
    if duration_ms == 0 {
        return None;
    }
    let total_height = content_height + UNSYNCED_END_ROOM;
    if total_height <= viewport_height {
        return None;
    }
    let fraction = (f64::from(position_ms) / f64::from(duration_ms)).clamp(0.0, 1.0) as f32;
    let max_offset = total_height - viewport_height;
    let target_offset = (content_height * fraction - viewport_height * 0.5).clamp(0.0, max_offset);
    Some(content_top + target_offset + viewport_height * 0.5)
}

/// Scrolls so the estimated reading position for untimed lyrics sits in view,
/// without asking egui to animate past the ends of the scroll range.
fn show_unsynced_position(
    ui: &egui::Ui,
    viewport_height: f32,
    position_ms: u32,
    duration_ms: u32,
    animation: Option<egui::style::ScrollAnimation>,
) {
    let content = ui.min_rect();
    let Some(y) = unsynced_scroll_center(
        content.top(),
        content.height(),
        viewport_height,
        position_ms,
        duration_ms,
    ) else {
        return;
    };
    let target = Rect::from_min_max(
        pos2(content.left(), y - 0.5),
        pos2(content.right(), y + 0.5),
    );
    match animation {
        Some(animation) => ui.scroll_to_rect_animation(target, Some(Align::Center), animation),
        None => ui.scroll_to_rect(target, Some(Align::Center)),
    }
}

/// The empty room to leave past the last line so the line being sung can
/// rise to where a sung line sits. `content_below` runs from that line's
/// centre to the last line's bottom plus the gap after it: once it already
/// reaches that far, no room is needed, and none is needed when no line is
/// being sung. A row too tall to rise to that position uses the same clamped
/// target as `show_sung_line`.
fn room_after_sung_line(
    viewport: f32,
    at: f32,
    line_height: f32,
    content_below: Option<f32>,
) -> f32 {
    content_below.map_or(0.0, |below| {
        (viewport - above_sung_line(viewport, at, line_height) - line_height / 2.0 - below).max(0.0)
    })
}

/// The room from the sung line's centre to the last line's bottom, plus the
/// gap the drawing loop leaves after the last line.
fn content_below_sung_line(
    sung_center: Option<f32>,
    last_bottom: f32,
    trailing_gap: f32,
) -> Option<f32> {
    sung_center.map(|center| (last_bottom - center).max(0.0) + trailing_gap)
}

/// The room to leave past the last lyric line. Timed words leave only what
/// the sung line still needs to rise; words without timing have no line to
/// raise, so they keep just this small floor.
const UNSYNCED_END_ROOM: f32 = 60.0;

fn end_room(
    viewport: f32,
    at: f32,
    synced: bool,
    line_height: f32,
    content_below: Option<f32>,
) -> f32 {
    if synced {
        room_after_sung_line(viewport, at, line_height, content_below)
    } else {
        UNSYNCED_END_ROOM
    }
}

/// How long a line takes to light up or fade.
const LIGHT_UP_SECONDS: f32 = 0.22;
pub(super) fn blend(from: egui::Color32, to: egui::Color32, t: f32) -> egui::Color32 {
    let t = t.clamp(0.0, 1.0);
    egui::Color32::from(egui::Rgba::from(from) * (1.0 - t) + egui::Rgba::from(to) * t)
}

/// How much of the white of the words the lines already sung keep in full
/// screen, the lines still to come, and the words of the line being sung
/// until they are sung, as Spicy Lyrics shades them.
const SUNG_ALREADY: f32 = 0.32;
const STILL_TO_COME: f32 = 0.3;
const BEING_SUNG: f32 = 0.42;
/// How much later each line still to come follows the view as it moves on
/// in full screen, in seconds per line between it and the one being sung,
/// and at most, so the lines come forward one after another, as Spicy
/// Lyrics moves them.
const LINE_LAG: f32 = 0.07;
const MOST_LINE_LAG: f32 = 0.45;

/// How far the ad-libs and other backing vocals of a line lit `lit` are
/// open, from 0, closed and taking no room, to 1: as Spicy Lyrics shows
/// them, they open under their line as it comes up, light up as they are
/// sung, and close once it is over. At once for less motion.
fn backing_open(lit: f32, stepped: bool) -> f32 {
    if stepped {
        return if lit > 0.5 { 1.0 } else { 0.0 };
    }
    lit * lit * (3.0 - 2.0 * lit)
}

/// How far below the place it is laid out at, `top`, a line `lines_off`
/// lines ahead of the one being sung shows while it catches up with the
/// view, while the view is `moving` on with the song; none otherwise.
fn lag(ctx: &egui::Context, id: egui::Id, top: f32, lines_off: usize, moving: bool) -> f32 {
    let time = if moving {
        (lines_off as f32 * LINE_LAG).min(MOST_LINE_LAG)
    } else {
        0.0
    };
    ctx.animate_value_with_time(id, top, time) - top
}
/// How far out of focus each line still to come is in full screen, per line
/// between it and the one being sung, as a share of its letters' size, and
/// the furthest it goes.
const OUT_OF_FOCUS: f32 = 0.035;
const MOST_OUT_OF_FOCUS: f32 = 0.2;
/// How big backing vocals are in full screen, as a share of the words'.
const FULLSCREEN_BACKING: f32 = 0.64;
/// How much the words of a line move when their timing is only estimated
/// from the lines', since the moment each word is sung is a guess.
const ESTIMATED_MOTION: f32 = 0.5;
/// A pause in the singing at least this long, in milliseconds, before the
/// first line or after a line whose end is known, shows the dots.
const PAUSE_MS: u32 = 3_500;

/// A line timed word by word, as this frame draws it.
struct Sung<'a> {
    line: &'a crate::lyrics::Line,
    position_ms: u32,
    /// How its words are drawn.
    words: super::karaoke::Look,
    /// How its backing vocals are drawn.
    backing: super::karaoke::Look,
    /// How far its backing vocals are open, from `backing_open`.
    backing_open: f32,
}

impl Sung<'_> {
    /// Takes the column's width and the height of the line's `words` and,
    /// `gap` below them, its `backing` vocals, and draws them filled as far
    /// as they are sung.
    fn show(
        &self,
        ui: &mut egui::Ui,
        words: &std::sync::Arc<egui::Galley>,
        backing: Option<&std::sync::Arc<egui::Galley>>,
        gap: f32,
        sense: Sense,
    ) -> egui::Response {
        let room = backing.map_or(0.0, |backing| (gap + backing.size().y) * self.backing_open);
        let height = words.size().y + room;
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), sense);
        if ui.is_rect_visible(rect) {
            let opposite = self.line.opposite;
            super::karaoke::paint(
                ui.painter(),
                super::karaoke::origin(rect, rect.top(), opposite),
                words,
                &self.line.syllables,
                self.position_ms,
                &self.words,
            );
            if let Some(backing) = backing.filter(|_| self.backing_open > 0.0) {
                // Opening, they show only as far as their room reaches.
                let reach = rect.bottom() + backing.size().y * 0.3 * self.backing_open;
                super::karaoke::paint(
                    &ui.painter().with_clip_rect(Rect::everything_above(reach)),
                    super::karaoke::origin(rect, rect.top() + words.size().y + gap, opposite),
                    backing,
                    &self.line.background,
                    self.position_ms,
                    &self.backing,
                );
            }
        }
        response
    }
}

/// Whether a line is filling word by word this frame, and when its next
/// syllable starts, for when to draw again.
#[derive(Default)]
struct Filling {
    any: bool,
    next_step: Option<u32>,
}

impl Filling {
    fn note(&mut self, line: &crate::lyrics::Line, position_ms: u32) {
        self.any = true;
        let steps = super::karaoke::next_step(&line.syllables, position_ms)
            .into_iter()
            .chain(super::karaoke::next_step(&line.background, position_ms));
        for at in steps {
            self.next_step = Some(self.next_step.map_or(at, |held| held.min(at)));
        }
    }

    /// Asks for the next frame the fill moves in while the song plays: the
    /// next frame while it glides, the next syllable when it steps.
    fn repaint(&self, ctx: &egui::Context, playing: bool, stepped: bool, position_ms: u32) {
        if !self.any || !playing {
            return;
        }
        if !stepped {
            ctx.request_repaint_after(super::karaoke::FILL_FRAME);
        } else if let Some(at) = self.next_step {
            ctx.request_repaint_after(std::time::Duration::from_millis(u64::from(
                at.saturating_sub(position_ms),
            )));
        }
    }
}

/// Opens the page a credit links to, as lrc.red asks of every place its
/// lyrics show.
fn follow_credit(ui: &egui::Ui, response: &egui::Response, link: Option<&'static str>) {
    let Some(url) = link else {
        return;
    };
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
}

/// Where the words come from and who timed them, for under the last line.
/// Words from the listener's own file need no credit.
/// Each with the page it links to, if its source asks for a link.
fn credits(
    locale: crate::i18n::Locale,
    lyrics: &crate::lyrics::Lyrics,
) -> Vec<(String, Option<&'static str>)> {
    let mut credits = Vec::new();
    if let Some(source) = lyrics
        .source
        .filter(|source| *source != crate::lyrics::Source::LocalFile)
    {
        credits.push((
            gettext(
                locale,
                // Translators: {source} is the name of a lyrics service, such as LRCLIB.
                "Lyrics from {source}",
            )
            .replace("{source}", source.name()),
            source.link(),
        ));
    }
    if !lyrics.credits.is_empty() {
        let names: Vec<String> = lyrics
            .credits
            .iter()
            .map(|name| format!("@{name}"))
            .collect();
        credits.push((
            gettext(
                locale,
                // Translators: {names} lists the people who timed the lyrics
                // word by word, such as "@someone, @another".
                "Timed by {names}",
            )
            .replace("{names}", &names.join(", ")),
            None,
        ));
    }
    credits
}

pub fn side_panel(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let fit = super::yielding_panel(
        ui,
        "lyrics-panel",
        theme::SIDE_PANEL_MIN_WIDTH..=640.0,
        app.settings.lyrics_width,
        ui.available_width() - super::topbar::least_width(ui.ctx()),
    );
    let panel = egui::Panel::right("lyrics-panel")
        .resizable(true)
        .default_size(app.settings.lyrics_width)
        .size_range(fit.range.clone())
        .show_separator_line(false)
        // The words run on under the floating player bar, whose frosted
        // glass lets the coming lines glow through, and the art with them.
        .frame(
            Frame::new()
                .fill(palette.panel)
                .inner_margin(Margin::same(12)),
        );
    let response = panel.show(ui, |ui| {
        // The song's art moves behind the words here too, as in full
        // screen, margins and all, and the panel turns dark over it.
        let whole = ui.max_rect().expand(12.0);
        let mut backdrop = ui.new_child(UiBuilder::new().max_rect(whole));
        backdrop.set_clip_rect(whole);
        let art = art_backdrop(app, &mut backdrop, whole);
        let palette = if art { theme::Palette::dark() } else { palette };
        if art {
            theme::apply_local(ui, &palette);
            // The edges of the words fade into the art, not into a band of
            // the panel's colour.
            ui.spacing_mut().scroll.fade.strength = 0.0;
        }
        let window_controls = super::window_controls_reservation(
            ui.ctx(),
            app.show_queue_panel,
            app.show_lyrics_panel,
            ui.available_width(),
        );
        ui.add_space(window_controls.lyrics_top);
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            theme::text(
                ui,
                gettext(app.locale, "Lyrics"),
                theme::bold(18.0),
                palette.text,
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if theme::icon_button(
                    ui,
                    Icon::X,
                    18.0,
                    palette.secondary,
                    palette.text,
                    &gettext(app.locale, "Close"),
                )
                .clicked()
                {
                    app.actions.push(Action::ToggleLyricsPanel);
                }
                if theme::icon_button(
                    ui,
                    Icon::Expand,
                    18.0,
                    palette.secondary,
                    palette.text,
                    &gettext(app.locale, "Full screen lyrics"),
                )
                .clicked()
                {
                    app.actions.push(Action::SetLyricsFullscreen(true));
                }
                let loaded = matches!(&app.lyrics, Loadable::Loaded(Some(_)));
                if loaded
                    && !app.lyrics_following
                    && theme::pill_button(
                        ui,
                        &palette,
                        &pgettext(app.locale, "lyrics", "Follow"),
                        false,
                    )
                    .clicked()
                {
                    app.lyrics_following = true;
                    app.lyrics_line_shown = None;
                }
            });
        });
        ui.add_space(8.0);
        panel_cover(app, ui, &palette);
        contents(app, ui, palette);
    });
    let current_width = response.response.rect.width();
    if (app.settings.lyrics_width - current_width).abs() > 1.0
        && super::panel_width_chosen(ui, "lyrics-panel", &fit)
    {
        app.settings.lyrics_width = current_width;
        app.actions.push(Action::SettingsChanged);
    }
}

/// The most of the panel's height the cover over the words takes.
const PANEL_COVER_SHARE: f32 = 0.4;

/// The playing song's cover at the top of the panel, over its words, as
/// wide as the panel while it leaves the words most of the height.
fn panel_cover(app: &mut App, ui: &mut egui::Ui, palette: &theme::Palette) {
    let Some(now) = app.now_playing() else {
        return;
    };
    let width = ui.available_width();
    let side = width.min(ui.available_height() * PANEL_COVER_SHARE).floor();
    if side < 64.0 {
        return;
    }
    let (row, _) = ui.allocate_exact_size(vec2(width, side), Sense::hover());
    let cover = Rect::from_center_size(row.center(), vec2(side, side));
    let radius = (side * 0.02).clamp(4.0, 8.0);
    ui.painter().add(
        egui::epaint::Shadow {
            offset: [0, 10],
            blur: 30,
            spread: 0,
            color: Color32::from_black_alpha(90),
        }
        .as_shape(cover, radius),
    );
    widgets::playing_cover(
        ui,
        palette,
        app.backend.art(),
        "lyrics-panel-cover",
        now.art_url.as_deref().or(now.art_small.as_deref()),
        cover,
        radius,
    );
    ui.add_space(12.0);
}

fn contents(app: &mut App, ui: &mut egui::Ui, palette: theme::Palette) {
    let Some(now) = app.now_playing() else {
        widgets::empty_state(
            ui,
            &palette,
            Icon::Mic,
            &gettext(app.locale, "Nothing playing"),
            &gettext(app.locale, "Play a song to see its lyrics."),
        );
        return;
    };
    let lyrics = match &app.lyrics {
        Loadable::NotLoaded | Loadable::Loading => {
            if !app.network_reachable {
                widgets::empty_state(
                    ui,
                    &palette,
                    Icon::WifiOff,
                    &gettext(app.locale, "You're offline"),
                    &gettext(
                        app.locale,
                        "Spotifast will reconnect automatically when your connection returns.",
                    ),
                );
            } else {
                widgets::loading_row(ui, &palette, app.locale);
            }
            return;
        }
        Loadable::Failed(error) => {
            if !app.network_reachable {
                widgets::empty_state(
                    ui,
                    &palette,
                    Icon::WifiOff,
                    &gettext(app.locale, "You're offline"),
                    &gettext(
                        app.locale,
                        "Spotifast will reconnect automatically when your connection returns.",
                    ),
                );
                return;
            }
            let message = gettext(
                app.locale,
                // Translators: Keep {error} unchanged. It is the original failure detail.
                "Couldn't fetch the lyrics: {error}",
            )
            .replace("{error}", error);
            ui.add_space(8.0);
            theme::text(ui, message, theme::regular(13.0), palette.secondary);
            ui.add_space(8.0);
            if theme::pill_button(ui, &palette, &gettext(app.locale, "Try again"), false).clicked()
            {
                app.request_lyrics();
            }
            return;
        }
        Loadable::Loaded(None) => {
            widgets::empty_state(
                ui,
                &palette,
                Icon::Mic,
                &gettext(app.locale, "No lyrics"),
                &gettext(app.locale, "No lyrics found for this track."),
            );
            return;
        }
        Loadable::Loaded(Some(lyrics)) if lyrics.instrumental => {
            widgets::empty_state(
                ui,
                &palette,
                Icon::Music,
                &gettext(app.locale, "Instrumental"),
                &gettext(app.locale, "No timed lyrics for this track."),
            );
            return;
        }
        Loadable::Loaded(Some(lyrics)) => lyrics.clone(),
    };

    let active = lyrics.active_line(now.position_ms);
    let position = lyrics_position(lyrics.synced, active, now.position_ms, now.duration_ms);
    let follow = app.lyrics_following && app.lyrics_line_shown != Some(position);
    // Every line is bold, in shades of the text colour as in full screen,
    // and the one being sung in full. A line takes 220 ms to light up or
    // fade, as in omarchy-lyrics.
    let scroll = crate::autoscroll::show(
        ui,
        "lyrics-scroll",
        egui::ScrollArea::vertical().auto_shrink([false, false]),
        egui::Vec2b::new(false, true),
        |ui| {
            // Before the first line there is nothing to highlight, so the
            // panel sits at the top rather than wherever it was left.
            if follow && lyrics.synced && active.is_none() {
                let top = ui.cursor().min;
                ui.scroll_to_rect(
                    egui::Rect::from_min_size(top, egui::vec2(1.0, 1.0)),
                    Some(Align::Min),
                );
            }
            ui.add_space(12.0);
            // Where the line being sung and the last line end, for the room
            // the last line needs below it.
            let mut sung_center = None;
            let mut sung_height = 0.0;
            let mut last_bottom = 0.0;
            let stepped = crate::motion::reduced(ui.ctx());
            let mut filling = Filling::default();
            for (index, line) in lyrics.lines.iter().enumerate() {
                let is_active = active == Some(index);
                // The other voice of a duet can still be singing its line.
                let sung_now = is_active || lyrics.still_sung(index, now.position_ms);
                let lit = ui.ctx().animate_bool_with_time(
                    egui::Id::unique("lyric-line").with(index),
                    sung_now,
                    crate::motion::seconds(ui.ctx(), LIGHT_UP_SECONDS),
                );
                // As in full screen: the words in shades of white, those
                // already sung a shade brighter than those to come.
                let ahead = active.is_none_or(|active| index > active);
                let rest =
                    palette
                        .text
                        .gamma_multiply(if ahead { STILL_TO_COME } else { SUNG_ALREADY });
                let color = if lyrics.synced {
                    blend(rest, palette.text, lit)
                } else {
                    palette.text
                };
                let font = theme::bold(LINE_SIZE);
                // A timed line with no words is the band playing on.
                let text = if line.text.is_empty() && lyrics.synced {
                    "\u{266a}"
                } else {
                    line.text.as_str()
                };
                let sense = if lyrics.synced {
                    Sense::click()
                } else {
                    Sense::hover()
                };
                let response = if lyrics.synced && super::karaoke::fills(line) {
                    let width = ui.available_width();
                    let words =
                        super::karaoke::layout(ui.painter(), text, font, width, line.opposite);
                    let backing = (!line.background.is_empty()).then(|| {
                        super::karaoke::layout(
                            ui.painter(),
                            &line.background_text(),
                            theme::regular(LINE_SIZE * super::karaoke::BACKING_SCALE),
                            width,
                            line.opposite,
                        )
                    });
                    let look = super::karaoke::Look {
                        unsung: blend(rest, palette.text.gamma_multiply(BEING_SUNG), lit),
                        sung: color,
                        motion: lit * PANEL_MOTION,
                        blur: 0.0,
                        stepped,
                        letters: false,
                    };
                    let open = backing_open(lit, stepped);
                    let sung = Sung {
                        line,
                        position_ms: now.position_ms,
                        words: look,
                        // Backing vocals stand a little behind the words.
                        backing: super::karaoke::Look {
                            unsung: look.unsung.gamma_multiply(0.8 * open),
                            sung: look.sung.gamma_multiply(0.8 * open),
                            ..look
                        },
                        backing_open: open,
                    };
                    let gap = LINE_SIZE * super::karaoke::BACKING_GAP;
                    let response = sung.show(ui, &words, backing.as_ref(), gap, sense);
                    if sung_now {
                        filling.note(line, now.position_ms);
                    }
                    response
                } else if crate::bidi::is_rtl(text) {
                    let galley = crate::bidi::layout(
                        ui.painter(),
                        text,
                        font,
                        color,
                        ui.available_width(),
                        usize::MAX,
                        None,
                    );
                    ui.add(egui::Label::new(galley).sense(sense))
                } else {
                    ui.add(
                        egui::Label::new(egui::RichText::new(text).font(font).color(color))
                            .sense(sense),
                    )
                };
                crate::autoscroll::row(ui, &response);
                let rect = response.rect;
                if is_active {
                    sung_center = Some(rect.center().y);
                    sung_height = rect.height();
                }
                last_bottom = rect.bottom();
                if lyrics.synced
                    && response.clicked()
                    && let Some(at_ms) = line.at_ms
                {
                    app.actions.push(Action::Seek(at_ms));
                    app.lyrics_following = true;
                }
                if is_active && follow {
                    show_sung_line(ui, rect, SUNG_LINE_AT, None);
                }
                ui.add_space(LINE_GAP);
            }
            // No frames while nobody can see the window.
            let moving = now.playing && app.visualiser_fps().is_some();
            filling.repaint(ui.ctx(), moving, stepped, now.position_ms);
            for (credit, link) in credits(app.locale, &lyrics) {
                let response = ui.add(
                    egui::Label::new(
                        egui::RichText::new(credit)
                            .font(theme::regular(12.0))
                            .color(palette.secondary),
                    )
                    .wrap()
                    .sense(Sense::click()),
                );
                follow_credit(ui, &response, link);
                last_bottom = response.rect.bottom();
            }
            // Words without timing can only be followed by the clock: sit
            // at the part of the text the song is probably at.
            if follow && !lyrics.synced {
                show_unsynced_position(
                    ui,
                    ui.clip_rect().height(),
                    now.position_ms,
                    now.duration_ms,
                    None,
                );
            }
            // Room for the last line to rise to where a sung line sits, only
            // as far as the line being sung still has to rise.
            ui.add_space(end_room(
                ui.clip_rect().height(),
                SUNG_LINE_AT,
                lyrics.synced,
                sung_height,
                content_below_sung_line(sung_center, last_bottom, LINE_GAP),
            ));
        },
    );
    crate::autoscroll::lyrics(ui, scroll.id);
    // Scrolling by hand means the reader wants to look elsewhere for a
    // while; the view picks the song back up on its own, or at once with
    // the Follow button in the header.
    let scrolled = ui.rect_contains_pointer(scroll.inner_rect)
        && ui.input(|input| input.smooth_scroll_delta.y != 0.0);
    let playing = app.now_playing().is_some_and(|now| now.playing);
    follow_after_reading(app, ui.ctx(), scrolled, playing);
    app.lyrics_line_shown = Some(position);
}

pub fn fullscreen(app: &mut App, ui: &mut egui::Ui, controls: bool) {
    // The whole window, the player bar's strip included: the bar comes and
    // goes over the view without moving anything in it.
    let window = ui.ctx().viewport_rect();
    egui::CentralPanel::default()
        .frame(Frame::new().fill(theme::Palette::dark().window))
        .show(ui, |ui| {
            let rect = ui.max_rect();
            background(app, ui, window);
            // The empty space is the backdrop's switch, as the player bar's
            // is its visualizer's. Everything drawn after this takes its own
            // clicks, and a drag is no click.
            #[cfg(feature = "milkdrop")]
            if ui
                .interact(rect, ui.scope_id().with("lyrics-backdrop"), Sense::click())
                .clicked()
            {
                app.actions.push(Action::ToggleLyricsMilkdrop);
            }
            let top = theme::titlebar_inset(ui.ctx()) + 24.0;
            if app.now_playing().is_some() && window.width() >= COVER_BESIDE_MIN_WIDTH {
                stage(app, ui, window, top, controls);
                corner_controls(app, ui, window, top, controls);
                return;
            }
            let width = fullscreen_content_width(rect.width());
            let region = Rect::from_min_max(
                pos2(rect.center().x - width / 2.0, rect.top() + top),
                pos2(rect.center().x + width / 2.0, rect.bottom()),
            );
            let mut content = ui.new_child(UiBuilder::new().max_rect(region));
            fullscreen_header(app, &mut content);
            content.add_space(20.0);
            track_heading(app, &mut content);
            content.add_space(16.0);
            fullscreen_contents(app, &mut content, even_size(width * 0.05, 24.0, 40.0));
        });
}

/// The narrowest window that shows the cover beside the lyrics; narrower
/// ones keep a single column with a small cover in the heading.
const COVER_BESIDE_MIN_WIDTH: f32 = 900.0;

/// An even number of points near `size`, within `least..=most`, so letters
/// sized from the window come in few sizes however it is resized.
fn even_size(size: f32, least: f32, most: f32) -> f32 {
    ((size / 2.0).round() * 2.0).clamp(least, most)
}

/// How much taller than the cover the cover and what is under it are: how
/// far the song has come, its title and its artists.
const UNDER_COVER: f32 = 0.36;

/// Where full screen puts the cover and the words in a room, in the
/// proportions Spicy Lyrics uses: the cover a third of the width across,
/// its middle a quarter of the way in, and the words from just short of the
/// middle to near the right edge, in letters a fortieth of the width tall.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stage {
    /// The cover, square.
    cover: Rect,
    /// The words, the room's whole height, so that they fade out at its
    /// edges.
    words: Rect,
    /// How big the words' letters are.
    size: f32,
}

impl Stage {
    fn beside(room: Rect) -> Self {
        let width = room.width();
        let side = (width * 0.32)
            .min(room.height() / (1.0 + UNDER_COVER) * 0.8)
            .max(120.0);
        let middle = pos2(
            room.left() + width * 0.26,
            room.center().y - side * UNDER_COVER / 2.0,
        );
        Self {
            cover: Rect::from_center_size(middle, vec2(side, side)),
            words: Rect::from_x_y_ranges(
                room.left() + width * 0.476..=room.left() + width * 0.93,
                room.y_range(),
            ),
            size: even_size(width * 0.025, 22.0, 64.0),
        }
    }

    /// The cover alone in the middle of `room`, while there are no words.
    fn alone(room: Rect) -> Rect {
        let side = (room.height() / (1.0 + UNDER_COVER) * 0.72)
            .min(room.width() * 0.5)
            .clamp(160.0, 560.0);
        Rect::from_center_size(
            pos2(room.center().x, room.center().y - side * UNDER_COVER / 2.0),
            vec2(side, side),
        )
    }
}

/// Full screen with the cover large, as Spicy Lyrics lays it out: on the
/// left, with the song's progress, title and artists under it and the words
/// to its right, or alone in the middle, a calm view of what is playing,
/// while there are no words to read.
fn stage(app: &mut App, ui: &mut egui::Ui, window: Rect, top: f32, controls: bool) {
    // The cover moves aside only for words to read. While they load it
    // stays in the middle, so a song that turns out to have none never
    // moves at all.
    let words = matches!(&app.lyrics, Loadable::Loaded(Some(lyrics)) if !lyrics.instrumental);
    // The queue docks right while its flag is on, under the corner's
    // buttons, and the rest is laid out in what remains.
    let mut room = window;
    if app.show_queue_panel {
        // Shared with the side panel's persisted width; the column's drag
        // strip writes the same field.
        let queue_width = app.settings.queue_width.clamp(
            super::queue::FULLSCREEN_COLUMN_MIN,
            super::queue::FULLSCREEN_COLUMN_MAX,
        );
        let queue_rect = Rect::from_min_max(
            pos2(
                window.right() - 48.0 - queue_width,
                window.top() + top + 56.0,
            ),
            pos2(window.right() - 48.0, window.bottom() - 40.0),
        );
        let mut queue_ui = ui.new_child(UiBuilder::new().max_rect(queue_rect));
        super::queue::fullscreen_column(app, &mut queue_ui);
        room.max.x = queue_rect.left() - 24.0;
    }
    if words {
        let stage = Stage::beside(room);
        if canvas_showing(app) {
            // Over a Canvas the video is the picture, and the song sits
            // small in the bottom left corner, as Spicy Lyrics puts it:
            // `song` ends where its progress runs.
            let side = (room.width() * CANVAS_SONG_WIDTH).clamp(220.0, 520.0);
            let left = room.left() + (room.width() * 0.015).max(24.0);
            let row = room.bottom() - CANVAS_SONG_ABOVE;
            let song = Rect::from_min_size(pos2(left, row - side), vec2(side, side));
            now_playing(app, ui, song, false, controls);
        } else {
            now_playing(app, ui, stage.cover, true, controls);
        }
        let mut content = ui.new_child(UiBuilder::new().max_rect(stage.words));
        fullscreen_contents(app, &mut content, stage.size);
        return;
    }
    let cover = Stage::alone(room);
    let bottom = now_playing(app, ui, cover, true, controls);
    // Why there are no words, quietly, under the song, or that they are
    // still being fetched.
    let (heading, detail) = match &app.lyrics {
        Loadable::Loaded(Some(_)) => (
            gettext(app.locale, "Instrumental"),
            gettext(app.locale, "No timed lyrics for this track."),
        ),
        Loadable::Loaded(None) => (
            gettext(app.locale, "No lyrics"),
            gettext(app.locale, "No lyrics found for this track."),
        ),
        Loadable::Failed(error) => (
            gettext(
                app.locale,
                // Translators: Keep {error} unchanged. It is the original failure detail.
                "Couldn't fetch the lyrics: {error}",
            )
            .replace("{error}", error)
            .into(),
            Default::default(),
        ),
        Loadable::NotLoaded | Loadable::Loading => {
            (gettext(app.locale, "Loading…"), Default::default())
        }
    };
    let heading = ui.painter().text(
        pos2(cover.center().x, bottom + 14.0),
        egui::Align2::CENTER_TOP,
        heading,
        theme::semibold(13.0),
        Color32::from_gray(200),
    );
    if matches!(app.lyrics, Loadable::Failed(_)) {
        let retry = Rect::from_center_size(
            pos2(cover.center().x, heading.bottom() + 24.0),
            vec2(cover.width(), 32.0),
        );
        let mut retry_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(retry)
                .layout(Layout::top_down(Align::Center)),
        );
        let label = gettext(app.locale, "Try again");
        if theme::pill_button(&mut retry_ui, &theme::Palette::dark(), &label, false).clicked() {
            app.actions.push(Action::RetryLyrics);
        }
        return;
    }
    ui.painter().text(
        pos2(cover.center().x, heading.bottom() + 4.0),
        egui::Align2::CENTER_TOP,
        detail,
        theme::regular(13.0),
        Color32::from_gray(170),
    );
}

/// The playing song's cover in `cover`, with how far the song has come and
/// its title and artists centred under it, as Spicy Lyrics shows them.
/// Returns where they end.
/// How long the controls on the cover take to come and go, in seconds.
const COVER_CONTROLS_FADE: f32 = 0.18;
/// The shade under them, as a black alpha out of 255, so they stay clear
/// on bright art.
const COVER_CONTROLS_SHADE: u8 = 120;
/// How far apart they are, and how far up from the cover's bottom edge
/// they sit, as shares of its side, as Spicy Lyrics places them.
const COVER_CONTROLS_APART: f32 = 0.14;
const COVER_CONTROLS_UP: f32 = 0.114;

/// The song's controls on the bottom of the cover in full screen, as
/// Spicy Lyrics has them: shuffle, previous, play or pause, next and repeat.
/// They come while the pointer is over the cover or the song under it, and
/// go with the player bar. Over a Canvas, `cover` is where the cover would
/// be, and the video needs no shade of their own.
fn cover_controls(app: &mut App, ui: &mut egui::Ui, cover: Rect, art: bool, controls: bool) {
    let Some(now) = app.now_playing() else {
        return;
    };
    let names = ["shuffle", "previous", "play", "next", "repeat"];
    let ids = names.map(|name| egui::Id::unique(("lyrics-cover-controls", name)));
    let side = cover.width();
    let zone = Rect::from_min_max(
        cover.min,
        pos2(cover.right(), cover.bottom() + side * UNDER_COVER),
    );
    let focused = ui
        .memory(|memory| memory.focused())
        .is_some_and(|id| ids.contains(&id));
    let wanted = (controls && ui.rect_contains_pointer(zone)) || focused;
    let shown = ui.ctx().animate_bool_with_time(
        egui::Id::unique("lyrics-cover-controls"),
        wanted,
        COVER_CONTROLS_FADE,
    );
    if shown == 0.0 {
        return;
    }
    if art {
        let radius = (side * 0.02).clamp(4.0, 10.0);
        let shade = Color32::from_black_alpha(COVER_CONTROLS_SHADE).gamma_multiply(shown);
        let foot = Rect::from_x_y_ranges(
            cover.x_range(),
            cover.bottom() - side * 0.3..=cover.bottom() - radius,
        );
        ui.painter().add(widgets::vertical_gradient(
            foot,
            Color32::TRANSPARENT,
            shade,
        ));
        let corners = radius.round() as u8;
        ui.painter().rect_filled(
            Rect::from_x_y_ranges(cover.x_range(), cover.bottom() - radius..=cover.bottom()),
            egui::CornerRadius {
                sw: corners,
                se: corners,
                ..Default::default()
            },
            shade,
        );
    }
    let mut row = ui.new_child(UiBuilder::new().max_rect(cover));
    row.multiply_opacity(shown);
    let up = if art {
        COVER_CONTROLS_UP
    } else {
        CANVAS_CONTROLS_UP
    };
    let y = cover.bottom() - side * up;
    let cell = |slot: f32, size: f32| {
        Rect::from_center_size(
            pos2(cover.center().x + slot * side * COVER_CONTROLS_APART, y),
            vec2(size + 16.0, size + 16.0),
        )
    };
    let small = (side * 0.05).clamp(16.0, 34.0);
    let middle = (side * 0.062).clamp(18.0, 40.0);
    let large = (side * 0.085).clamp(24.0, 54.0);
    let (on, off) = (Color32::WHITE, Color32::from_white_alpha(150));
    let calm = Color32::from_white_alpha(225);
    let shuffle = theme::icon_button_in_cell(
        &row,
        ids[0],
        cell(-2.0, small),
        Icon::Shuffle,
        small,
        if now.shuffle { on } else { off },
        on,
        false,
        &gettext(app.locale, "Shuffle"),
    );
    shuffle.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::CheckBox,
            true,
            now.shuffle,
            gettext(app.locale, "Shuffle"),
        )
    });
    if shuffle.clicked() {
        app.actions.push(Action::ToggleShuffle);
    }
    let previous = &gettext(app.locale, "Previous");
    if theme::icon_button_in_cell(
        &row,
        ids[1],
        cell(-1.0, middle),
        Icon::SkipBackFilled,
        middle,
        calm,
        on,
        false,
        previous,
    )
    .clicked()
    {
        app.actions.push(Action::Previous);
    }
    let (icon, name) = if now.playing {
        (Icon::PauseFilled, gettext(app.locale, "Pause"))
    } else {
        (Icon::PlayFilled, gettext(app.locale, "Play"))
    };
    if theme::icon_button_in_cell(
        &row,
        ids[2],
        cell(0.0, large),
        icon,
        large,
        on,
        on,
        false,
        &name,
    )
    .clicked()
    {
        app.actions.push(Action::TogglePlay);
    }
    let next = &gettext(app.locale, "Next");
    if theme::icon_button_in_cell(
        &row,
        ids[3],
        cell(1.0, middle),
        Icon::SkipForwardFilled,
        middle,
        calm,
        on,
        false,
        next,
    )
    .clicked()
    {
        app.actions.push(Action::Next);
    }
    let (icon, color, name) = match now.repeat {
        crate::player::RepeatMode::Off => (Icon::Repeat, off, gettext(app.locale, "Repeat")),
        crate::player::RepeatMode::Context => (Icon::Repeat, on, gettext(app.locale, "Repeat one")),
        crate::player::RepeatMode::Track => (Icon::Repeat1, on, gettext(app.locale, "Repeat off")),
    };
    if theme::icon_button_in_cell(
        &row,
        ids[4],
        cell(2.0, small),
        icon,
        small,
        color,
        on,
        false,
        &name,
    )
    .clicked()
    {
        app.actions.push(Action::CycleRepeat);
    }
}

fn now_playing(
    app: &mut App,
    ui: &mut egui::Ui,
    cover: Rect,
    cover_shown: bool,
    controls: bool,
) -> f32 {
    let Some(now) = app.now_playing() else {
        return cover.bottom();
    };
    let dark = theme::Palette::dark();
    let side = cover.width();
    // Unless a Canvas plays: then the video is the picture, and `cover` only
    // places the song under where the cover would be.
    if cover_shown {
        let radius = (side * 0.02).clamp(4.0, 10.0);
        ui.painter().add(
            egui::epaint::Shadow {
                offset: [0, 18],
                blur: 48,
                spread: 0,
                color: Color32::from_black_alpha(110),
            }
            .as_shape(cover, radius),
        );
        widgets::playing_cover(
            ui,
            &dark,
            app.backend.art(),
            "fullscreen-lyrics",
            now.art_url.as_deref().or(now.art_small.as_deref()),
            cover,
            radius,
        );
        let art = now.art_url.is_some() || now.art_small.is_some();
        cover_opens_immersive(app, ui, cover, art);
    }
    cover_controls(app, ui, cover, cover_shown, controls);
    // How far the song has come, between the time gone and the whole:
    // under the cover, or along the bottom of where it would be.
    let row = if cover_shown {
        cover.bottom() + side * 0.075
    } else {
        cover.bottom()
    };
    let duration = now.duration_ms;
    let shown = app.seek_preview.map_or(now.position_ms, |fraction| {
        (fraction * duration as f32) as u32
    });
    let times = theme::regular(even_size(side * 0.034, 10.0, 16.0));
    let time_color = Color32::WHITE.gamma_multiply(0.75);
    let gone = ui.painter().text(
        pos2(cover.left(), row),
        egui::Align2::LEFT_CENTER,
        crate::util::format_duration_ms(shown),
        times.clone(),
        time_color,
    );
    let whole = ui.painter().text(
        pos2(cover.right(), row),
        egui::Align2::RIGHT_CENTER,
        crate::util::format_duration_ms(duration),
        times,
        time_color,
    );
    let bar = Rect::from_x_y_ranges(
        gone.right() + 10.0..=(whole.left() - 10.0).max(gone.right() + 11.0),
        row - 8.0..=row + 8.0,
    );
    let fraction = if duration > 0 {
        now.position_ms as f32 / duration as f32
    } else {
        0.0
    };
    // White all along, as the words are.
    let slider = theme::Palette {
        accent: dark.text,
        ..dark
    };
    match widgets::thin_slider_at(
        ui,
        &slider,
        egui::Id::unique("lyrics-seek-slider"),
        &gettext(app.locale, "Playback position (%)"),
        fraction,
        bar,
        None,
    ) {
        widgets::SliderEvent::Dragging(value) => app.seek_preview = Some(value),
        widgets::SliderEvent::Committed(value) => {
            app.seek_preview = None;
            if duration > 0 {
                app.actions
                    .push(Action::Seek((value * duration as f32) as u32));
            }
        }
        widgets::SliderEvent::None => {}
    }
    // The title and artists, and how often the song was played: centred
    // under the cover, or over a Canvas smaller, on the left, above the
    // progress, so they are laid out from the bottom up.
    let (words, layout, [title, artists]) = if cover_shown {
        (
            Rect::from_min_max(
                pos2(cover.left(), row + side * 0.06),
                pos2(cover.right(), row + side * 0.06 + side),
            ),
            Layout::top_down(Align::Center),
            [
                even_size(side * 0.062, 16.0, 30.0),
                even_size(side * 0.044, 12.0, 22.0),
            ],
        )
    } else {
        (
            Rect::from_min_max(cover.min, pos2(cover.right(), row - side * 0.05)),
            Layout::bottom_up(Align::Min),
            [
                even_size(side * 0.05, 13.0, 24.0),
                even_size(side * 0.036, 11.0, 18.0),
            ],
        )
    };
    let mut text = ui.new_child(UiBuilder::new().max_rect(words).layout(layout));
    text.spacing_mut().item_spacing.y = 2.0;
    // The title opens its album, or an episode's its show, as on the bar.
    let home = match (&now.album_id, &now.show_id) {
        (Some(id), _) => Some(Page::Album(id.clone())),
        (None, Some(id)) => Some(Page::Show(id.clone())),
        (None, None) => None,
    };
    let mut lines = vec![match home {
        Some(page) => SongLine::Title(now.title.clone(), theme::bold(title), page),
        None => SongLine::Text(
            egui::RichText::new(&now.title)
                .font(theme::bold(title))
                .extra_letter_spacing(-TITLE_TRACKING * title)
                .color(Color32::WHITE),
        ),
    }];
    // The artists, each opening their page out of full screen.
    let artists_color = Color32::WHITE.gamma_multiply(0.72);
    if now.artists.is_empty() {
        lines.push(SongLine::Text(
            egui::RichText::new(&now.subtitle)
                .font(theme::regular(artists))
                .color(artists_color),
        ));
    } else {
        lines.push(SongLine::Names(
            now.artists.clone(),
            theme::regular(artists),
            artists_color,
            false,
        ));
    }
    let small = theme::regular((artists - 2.0).max(11.0));
    if let Some(plays) = plays_line(app, &now) {
        lines.push(SongLine::Text(
            egui::RichText::new(plays)
                .font(small.clone())
                .color(Color32::WHITE.gamma_multiply(0.55)),
        ));
    }
    // Who produced it, by name alone, as Spotify's credits list them; a
    // name with a Spotify profile opens it, out of full screen.
    if !now.is_episode {
        let producers = app.producers_of(&now.uri);
        if !producers.is_empty() {
            lines.push(SongLine::Names(
                producers,
                small,
                Color32::WHITE.gamma_multiply(0.45),
                true,
            ));
        }
    }
    if !cover_shown {
        lines.reverse();
    }
    let mut opened = None;
    for line in lines {
        match line {
            SongLine::Text(line) => {
                text.add(egui::Label::new(line).truncate());
            }
            SongLine::Title(title, font, page) => {
                let spacing = -TITLE_TRACKING * font.size;
                if theme::spaced_link(&mut text, title, font, Color32::WHITE, spacing).clicked() {
                    opened = Some(Action::Open(page));
                }
            }
            SongLine::Names(names, font, color, producers) => {
                if let Some(index) = widgets::name_row(&mut text, &names, font, color, producers) {
                    let name = &names[index];
                    opened = if producers {
                        Some(Action::OpenProducer(name.name.clone()))
                    } else {
                        name.id.clone().map(|id| Action::Open(Page::Artist(id)))
                    };
                }
            }
        }
    }
    if let Some(action) = opened {
        app.actions.push(Action::SetLyricsFullscreen(false));
        app.actions.push(action);
    }
    text.min_rect().bottom()
}

/// How much tighter than Inter's own spacing the full screen title is set,
/// as a share of its size: Inter wants it at display sizes, and it gives
/// the title the close, clean look of Spicy Lyrics'.
const TITLE_TRACKING: f32 = 0.022;

/// A line of the song under its cover in full screen.
enum SongLine {
    Text(egui::RichText),
    /// The title, a link to its page.
    Title(String, egui::FontId, Page),
    /// Artists, each a link to their page where Spotify has one, or, when
    /// the last field says so, producers, each a link that finds theirs.
    Names(
        Vec<crate::api::models::ArtistRef>,
        egui::FontId,
        Color32,
        bool,
    ),
}

/// How far the dark disc behind the Leave button reaches past it, in
/// points, and how dark it is, as a black alpha out of 255.
const LEAVE_DISC_MARGIN: f32 = 6.0;
const LEAVE_DISC_SHADE: u8 = 110;

/// The ways out of full screen and back to the song, in the top right
/// corner: Leave while the controls show, and Follow whenever the reader
/// has scrolled away from the song.
fn corner_controls(app: &mut App, ui: &mut egui::Ui, window: Rect, top: f32, controls: bool) {
    let loaded = matches!(&app.lyrics, Loadable::Loaded(Some(_)));
    let follow = loaded && !app.lyrics_following;
    if !controls && !follow {
        return;
    }
    let palette = theme::Palette::dark();
    let corner = Rect::from_min_max(
        pos2(window.right() - 48.0 - 360.0, window.top() + top),
        pos2(window.right() - 48.0, window.top() + top + 32.0),
    );
    let mut corner = ui.new_child(
        UiBuilder::new()
            .max_rect(corner)
            .layout(Layout::right_to_left(Align::Center)),
    );
    // A dark disc keeps the way out plain over a bright Canvas or cover.
    let disc = corner.painter().add(egui::Shape::Noop);
    if controls {
        let leave = theme::icon_button(
            &mut corner,
            Icon::Shrink,
            18.0,
            palette.text,
            palette.text,
            &gettext(app.locale, "Leave full screen (Esc)"),
        );
        corner.painter().set(
            disc,
            egui::Shape::circle_filled(
                leave.rect.center(),
                leave.rect.size().max_elem() * 0.5 + LEAVE_DISC_MARGIN,
                Color32::from_black_alpha(LEAVE_DISC_SHADE),
            ),
        );
        if leave.clicked() {
            app.actions.push(Action::SetLyricsFullscreen(false));
        }
    }
    if follow
        && theme::pill_button(
            &mut corner,
            &palette,
            &pgettext(app.locale, "lyrics", "Follow"),
            false,
        )
        .clicked()
    {
        app.actions.push(Action::FollowLyrics);
    }
}

/// How long the words are left alone after scrolling by hand before the
/// view follows the song again, in seconds.
const READING_FOR: f64 = 4.0;

/// What scrolling by hand does to following the song.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reading {
    /// Stop following until this time, in seconds, unless the reader
    /// scrolls again before then.
    Stop(f64),
    /// Follow the song again.
    Follow,
    /// Follow again at this time, in seconds.
    Wait(f64),
    /// Nothing changes.
    Nothing,
}

/// What scrolling by hand, or leaving the words alone since, does at `now`,
/// in seconds: as in Spicy Lyrics, scrolling stops the view following the
/// song so the reader can look elsewhere, and once the words are left alone
/// for `READING_FOR` while the song plays, it follows again. `until` is
/// when it was due to follow again, if the reader scrolled.
fn reading(
    now: f64,
    scrolled: bool,
    following: bool,
    playing: bool,
    until: Option<f64>,
) -> Reading {
    if scrolled {
        return Reading::Stop(now + READING_FOR);
    }
    match until {
        Some(until) if !following && playing && now >= until => Reading::Follow,
        Some(until) if !following && playing => Reading::Wait(until),
        _ => Reading::Nothing,
    }
}

/// Applies [`reading`] to the app, `scrolled` saying whether the reader
/// scrolled the words by hand this frame.
fn follow_after_reading(app: &mut App, ctx: &egui::Context, scrolled: bool, playing: bool) {
    let id = egui::Id::unique("lyrics-reading-until");
    let now = ctx.input(|input| input.time);
    let until = ctx.data(|data| data.get_temp::<f64>(id));
    match reading(now, scrolled, app.lyrics_following, playing, until) {
        Reading::Stop(until) => {
            ctx.data_mut(|data| data.insert_temp(id, until));
            if app.lyrics_following {
                app.actions.push(Action::PauseLyricsFollow);
            }
        }
        Reading::Follow => {
            ctx.data_mut(|data| data.remove::<f64>(id));
            app.actions.push(Action::FollowLyrics);
        }
        Reading::Wait(until) => {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(until - now));
        }
        Reading::Nothing => {}
    }
}

/// How long full screen lyrics keep their controls after the pointer last
/// moved, in seconds.
const CONTROLS_FOR: f64 = 3.0;

/// Whether full screen lyrics show their controls this frame: the player
/// bar and the button that leaves. As in Spicy Lyrics, once the pointer
/// rests only the cover and the words stay. The controls show as full
/// screen opens, come back when the pointer moves, a button or key is
/// pressed, the view is scrolled or a screen reader acts, and stay while
/// the pointer is over the bar, a control has the keyboard's focus, a menu
/// is open or the song is paused.
pub fn fullscreen_controls(app: &App, ctx: &egui::Context) -> bool {
    let id = egui::Id::unique("lyrics-controls-until");
    let window = ctx.viewport_rect();
    let (now, stirred, over_bar, inside) = ctx.input(|input| {
        let stirred = !input.events.is_empty() || input.pointer.any_down() || input.is_scrolling();
        let hover = input.pointer.hover_pos();
        let over_bar = hover.is_some_and(|pos| pos.y >= window.bottom() - theme::PLAYER_BAR_HEIGHT);
        (input.time, stirred, over_bar, hover.is_some())
    });
    let paused = app.now_playing().is_none_or(|now| !now.playing);
    let focused = ctx.memory(|memory| memory.focused().is_some());
    let held = stirred || over_bar || focused || paused || ctx.any_popup_open();
    // Asked every pass while full screen shows, so a pass without asking
    // means it has just opened.
    let pass = ctx.cumulative_pass_nr();
    let until = ctx.data_mut(|data| {
        let (until, asked) = data.get_temp_mut_or(id, (f64::NEG_INFINITY, None::<u64>));
        let opened = asked.is_none_or(|asked| asked + 1 < pass);
        *asked = Some(pass);
        if held || opened {
            *until = now + CONTROLS_FOR;
        }
        *until
    });
    if now < until {
        // While the song is paused they stay, so nothing is due.
        if !paused {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(until - now));
        }
        return true;
    }
    if inside {
        ctx.set_cursor_icon(egui::CursorIcon::None);
    }
    false
}

/// The number a plural form is chosen by for `count`, which can pass four
/// billion. Languages choose by the last two digits at most, so those stay,
/// and a count that large is never one.
fn plural_count(count: u64) -> u32 {
    u32::try_from(count).unwrap_or((count % 1_000_000) as u32 + 1_000_000)
}

/// How often Spotify says the playing song was played, once its album's
/// counts are here; asks for them while the playback session can read them.
fn plays_line(app: &mut App, now: &crate::app::NowPlaying) -> Option<String> {
    if now.is_episode || !app.plays_in_lists() {
        return None;
    }
    if let Some(plays) = app.play_counts.get(&now.uri).copied() {
        return Some(
            ngettext(
                app.locale,
                // Translators: {count} is how often Spotify says a song was played.
                "{count} play",
                "{count} plays",
                plural_count(plays),
            )
            .replace("{count}", &crate::util::format_count(plays)),
        );
    }
    if let Some(album) = &now.album_id {
        let album = format!("spotify:album:{album}");
        if app.play_counts_due(&album) {
            app.actions.push(Action::RequestPlayCounts(album));
        }
    }
    None
}

/// The playing song's title and artists under the cover, clickable as on
/// the player bar: the title opens the album (or the show, for a podcast),
/// an artist opens their page. The labels keep the sizes and colours the
/// view already had; the hover underline is the only sign they are links.
fn clickable_track_text(
    app: &mut App,
    ui: &mut egui::Ui,
    now: &NowPlaying,
    subtitle_font: egui::FontId,
    subtitle_color: Color32,
    align: Align,
) {
    // A title with nowhere to go reads as plain text: only a real
    // destination earns the link's underline, as with the artists below.
    let title = if now.album_id.is_some() || now.show_id.is_some() {
        theme::link(ui, &now.title, theme::semibold(22.0), Color32::WHITE)
    } else {
        theme::text(ui, &now.title, theme::semibold(22.0), Color32::WHITE)
    };
    if title.clicked() {
        if let Some(id) = &now.album_id {
            app.actions.push(Action::Open(Page::Album(id.clone())));
        } else if let Some(id) = &now.show_id {
            app.actions.push(Action::Open(Page::Show(id.clone())));
        }
    }
    if now.artists.is_empty() {
        // An episode: the line under the title is the show's name.
        let response = if now.show_id.is_some() {
            theme::link(ui, &now.subtitle, subtitle_font, subtitle_color)
        } else {
            theme::text(ui, &now.subtitle, subtitle_font, subtitle_color)
        };
        if response.clicked()
            && let Some(id) = &now.show_id
        {
            app.actions.push(Action::Open(Page::Show(id.clone())));
        }
    } else {
        // egui lays a row out from its left edge whatever the row's main
        // alignment says, so centring the names where the column centres
        // its words takes a row measured first, handed a rect of its own
        // width. The height is measured too: an unbounded rect would show
        // up unbounded in the screen-reader tree.
        let measure = |text: &str| {
            ui.painter()
                .layout_no_wrap(text.to_owned(), subtitle_font.clone(), subtitle_color)
                .size()
        };
        let mut size = egui::Vec2::ZERO;
        for (index, artist) in now.artists.iter().enumerate() {
            if index > 0 {
                size.x += measure(", ").x;
            }
            let measured = measure(&artist.name);
            size.x += measured.x;
            size.y = size.y.max(measured.y);
        }
        let width = size.x.min(ui.available_width());
        let left = match align {
            Align::Center => ui.cursor().min.x + (ui.available_width() - width) / 2.0,
            _ => ui.cursor().min.x,
        };
        let mut row = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_size(
                    pos2(left, ui.cursor().min.y),
                    vec2(width, size.y),
                ))
                .layout(Layout::left_to_right(Align::Center)),
        );
        row.spacing_mut().item_spacing.x = 0.0;
        for (index, artist) in now.artists.iter().enumerate() {
            if index > 0 {
                theme::text(&mut row, ", ", subtitle_font.clone(), subtitle_color);
            }
            let response = if artist.id.is_some() {
                theme::link(
                    &mut row,
                    &artist.name,
                    subtitle_font.clone(),
                    subtitle_color,
                )
            } else {
                theme::text(
                    &mut row,
                    &artist.name,
                    subtitle_font.clone(),
                    subtitle_color,
                )
            };
            if response.clicked()
                && let Some(id) = &artist.id
            {
                app.actions.push(Action::Open(Page::Artist(id.clone())));
            }
        }
    }
}

fn fullscreen_content_width(viewport_width: f32) -> f32 {
    let available = (viewport_width - 48.0).max(0.0);
    (viewport_width * 0.72).clamp(400.0, 960.0).min(available)
}

fn preferred_backdrop_art(small: Option<String>, large: Option<String>) -> Option<String> {
    small.or(large)
}

/// How bright the brightest of the picture may stay behind the words, so a
/// white preset reads like the dimmed art does.
const BACKDROP_GLOW: f32 = 0.2;
/// The dimming's limits: even a dark preset's sparks stay this far under the
/// white of the words, and a bright one is never lost altogether.
const BACKDROP_DIM: std::ops::RangeInclusive<f32> = 0.2..=0.32;

/// How much of the picture's brightness to keep, for one this bright.
fn backdrop_dim(glow: f32) -> f32 {
    (BACKDROP_GLOW / glow.max(0.01)).clamp(*BACKDROP_DIM.start(), *BACKDROP_DIM.end())
}

/// MilkDrop filling `rect`, dimmed so the words stay clear whatever it draws.
/// `false` leaves the art: there is no picture yet, or none to be had.
#[cfg(feature = "milkdrop")]
fn milkdrop_backdrop(app: &mut App, ui: &mut egui::Ui, rect: Rect) -> bool {
    use crate::milkdrop::pane::{Picture, UV};
    if !app.milkdrop_behind_lyrics() {
        return false;
    }
    let ctx = ui.ctx().clone();
    let pixels = rect.size() * ctx.pixels_per_point();
    let picture = app.milkdrop_picture(&ctx, [pixels.x, pixels.y]);
    let Picture::Frame(texture) = picture else {
        if picture == Picture::Waiting {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        } else {
            // No MilkDrop to be had: as if the art was never clicked.
            app.actions.push(Action::LeaveImmersive);
        }
        return false;
    };
    app.immersive_arrived();
    let dim = ctx.animate_value_with_time(
        egui::Id::unique("lyrics-backdrop-dim"),
        backdrop_dim(app.milkdrop_glow()),
        crate::motion::seconds(&ctx, 0.5),
    );
    let tint = Color32::from_gray((dim * 255.0).round() as u8);
    ui.painter()
        .with_clip_rect(rect)
        .image(texture, rect, UV, tint);
    if app.now_playing().is_some_and(|now| now.playing) {
        theme::visualiser_frame(&ctx, Some(app.milkdrop_pane_fps()));
    }
    true
}

/// MilkDrop alone, edge to edge and at full brightness, under the root of the
/// window so that the player bar comes and goes over it without resizing it.
/// Returns whether the controls show.
#[cfg(feature = "milkdrop")]
pub fn immersive(app: &mut App, ui: &mut egui::Ui) -> bool {
    use crate::milkdrop::pane::{Picture, UV};
    let ctx = ui.ctx().clone();
    let rect = ctx.viewport_rect();
    ui.painter().rect_filled(rect, 0.0, Color32::BLACK);
    let pixels = rect.size() * ctx.pixels_per_point();
    match app.milkdrop_picture(&ctx, [pixels.x, pixels.y]) {
        Picture::Frame(texture) => {
            ui.painter().image(texture, rect, UV, Color32::WHITE);
        }
        Picture::Waiting => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
        Picture::None => app.actions.push(Action::LeaveImmersive),
    }
    if app.now_playing().is_some_and(|now| now.playing) {
        theme::visualiser_frame(&ctx, Some(app.milkdrop_pane_fps()));
    }
    let moved = ctx.input(|input| input.pointer.delta() != egui::Vec2::ZERO);
    let now = ctx.input(|input| input.time);
    let left = app.immersive_controls(moved, now);
    match left {
        Some(left) => ctx.request_repaint_after(std::time::Duration::from_secs_f64(left)),
        None => ctx.set_cursor_icon(egui::CursorIcon::None),
    }
    left.is_some()
}

/// Everything in immersive mode that is not a control: any click there brings
/// the view back.
#[cfg(feature = "milkdrop")]
pub fn immersive_click(app: &mut App, ui: &mut egui::Ui) {
    egui::CentralPanel::default()
        .frame(Frame::new())
        .show(ui, |ui| {
            let rect = ui.max_rect();
            if ui
                .interact(rect, ui.scope_id().with("immersive"), Sense::click())
                .clicked()
            {
                app.actions.push(Action::LeaveImmersive);
            }
        });
}

/// The cover is the way into immersive mode, if there is MilkDrop to go to.
fn cover_opens_immersive(app: &mut App, ui: &egui::Ui, cover: Rect, art: bool) {
    #[cfg(feature = "milkdrop")]
    if art
        && ui
            .interact(cover, ui.scope_id().with("lyrics-cover"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    {
        app.actions.push(Action::EnterImmersive);
    }
    #[cfg(not(feature = "milkdrop"))]
    let _ = (app, ui, cover, art);
}

/// How dark the bottom of the window is kept over a Canvas, as a black
/// alpha out of 255, so the song there stays easy to read.
const CANVAS_FOOT_SHADE: u8 = 90;
/// How much of the window's width the Canvas takes, from the left, and how
/// much of that it fills in full before it fades into the moving art:
/// sharp over the left third, half faded where the words begin, and gone
/// not far into them, so they stay easy to read.
const CANVAS_WIDTH: f32 = 0.58;
const CANVAS_SOLID: f32 = 0.62;
/// How far in from the window's edges the Canvas sits, as a share of the
/// window's height, so a thin band of the moving art shows round it and
/// the video looks set into it, and how far in from its own edges it
/// fades in from that art, so it has no hard edge anywhere.
const CANVAS_INSET: f32 = 0.016;
const CANVAS_FEATHER: f32 = 0.09;
/// How many steps each soft edge of a Canvas is drawn in, along its curve.
const EDGE_STEPS: u32 = 6;

/// Where full screen plays a Canvas in the window `rect`.
#[derive(Clone, Copy, Debug)]
struct CanvasPlace {
    /// The video's region, inset from the window's left, top and bottom.
    region: Rect,
    /// Where the video stops being solid and starts to fade.
    solid: f32,
    /// How far in from its left, top and bottom edges it fades in.
    feather: f32,
}

impl CanvasPlace {
    fn in_window(rect: Rect) -> Self {
        let inset = (rect.height() * CANVAS_INSET).clamp(10.0, 20.0);
        let region = Rect::from_min_max(
            rect.min + vec2(inset, inset),
            pos2(
                rect.left() + rect.width() * CANVAS_WIDTH,
                rect.bottom() - inset,
            ),
        );
        let solid = region.left() + region.width() * CANVAS_SOLID;
        let feather = (rect.height() * CANVAS_FEATHER)
            .clamp(40.0, 140.0)
            .min((solid - region.left()) / 2.0)
            .min(region.height() / 4.0)
            .max(0.0);
        Self {
            region,
            solid,
            feather,
        }
    }

    /// How opaque the video is at `x`: whole over its solid part, fading
    /// to nothing at its right end.
    #[cfg(test)]
    fn alpha_at(&self, x: f32) -> f32 {
        if x <= self.solid {
            1.0
        } else {
            ((self.region.right() - x) / (self.region.right() - self.solid)).clamp(0.0, 1.0)
        }
    }

    /// The video as a mesh over `uv` of `texture`: a grid whose edges are
    /// clear and whose middle is whole, so the video comes in softly from
    /// the art round it and fades out to the right.
    fn mesh(&self, texture: egui::TextureId, uv: Rect) -> egui::Mesh {
        let region = self.region;
        let uv_at = |point: egui::Pos2| {
            pos2(
                uv.left() + uv.width() * (point.x - region.left()) / region.width(),
                uv.top() + uv.height() * (point.y - region.top()) / region.height(),
            )
        };
        let feather = self.feather;
        // Columns and rows with how whole the video is along each: clear at
        // the region's edges, coming in along an S-curve over `feather` so
        // no line shows where it starts or ends, whole in the middle, and
        // going out the same way at the right end of the fade.
        let ramp = |from: f32, to: f32| {
            (0..=EDGE_STEPS).map(move |step| {
                let t = step as f32 / EDGE_STEPS as f32;
                (from + (to - from) * t, t * t * (3.0 - 2.0 * t))
            })
        };
        let columns: Vec<(f32, f32)> = ramp(region.left(), region.left() + feather)
            .chain(
                ramp(region.right(), self.solid)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev(),
            )
            .collect();
        let rows: Vec<(f32, f32)> = ramp(region.top(), region.top() + feather)
            .chain(
                ramp(region.bottom(), region.bottom() - feather)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev(),
            )
            .collect();
        let mut video = egui::Mesh::with_texture(texture);
        for &(y, across) in &rows {
            for &(x, along) in &columns {
                let point = pos2(x, y);
                let alpha = (255.0 * along * across).round() as u8;
                video.vertices.push(egui::epaint::Vertex {
                    pos: point,
                    uv: uv_at(point),
                    color: Color32::from_white_alpha(alpha),
                });
            }
        }
        let across = columns.len() as u32;
        let alpha = |index: u32| f32::from(video.vertices[index as usize].color.a());
        let mut triangles = Vec::new();
        for row in 0..rows.len() as u32 - 1 {
            for column in 0..across - 1 {
                let top_left = row * across + column;
                let (top_right, bottom_left, bottom_right) =
                    (top_left + 1, top_left + across, top_left + across + 1);
                // Each square is cut along the diagonal that changes most,
                // so a corner fades the same way along both of its edges.
                if (alpha(top_right) - alpha(bottom_left)).abs()
                    > (alpha(top_left) - alpha(bottom_right)).abs()
                {
                    triangles.push([top_left, top_right, bottom_left]);
                    triangles.push([top_right, bottom_right, bottom_left]);
                } else {
                    triangles.push([top_left, top_right, bottom_right]);
                    triangles.push([top_left, bottom_right, bottom_left]);
                }
            }
        }
        for [a, b, c] in triangles {
            video.add_triangle(a, b, c);
        }
        video
    }
}
/// How wide the song's progress is over a Canvas, as a share of the
/// window, and how far above the window's bottom edge it sits, in points,
/// as low as Spicy Lyrics puts it: no player bar comes up over it.
const CANVAS_SONG_WIDTH: f32 = 0.285;
const CANVAS_SONG_ABOVE: f32 = 56.0;

/// Whether full screen lyrics lay the song out large, with its controls on
/// the cover instead of in the player bar: while a song plays, in a window
/// wide enough.
pub fn cover_holds_controls(app: &App, ctx: &egui::Context) -> bool {
    app.now_playing().is_some() && ctx.viewport_rect().width() >= COVER_BESIDE_MIN_WIDTH
}
/// How far above the progress the controls come over a Canvas, as a share
/// of its width: over the title and artists.
const CANVAS_CONTROLS_UP: f32 = 0.3;

/// Plays the song's Canvas on the left of the window, sharp, fading into
/// the moving art towards the words on the right, as Spicy Lyrics shows
/// it; false while it has none, or none to show yet.
fn canvas_backdrop(app: &mut App, ui: &mut egui::Ui, rect: Rect) -> bool {
    let Some(now) = app.now_playing() else {
        app.canvas_player = None;
        return false;
    };
    app.request_canvas(&now.uri);
    let video = match app.canvases.get(&now.uri) {
        Some(Loadable::Loaded(Some(video))) => video.clone(),
        _ => {
            app.canvas_player = None;
            return false;
        }
    };
    if app
        .canvas_player
        .as_ref()
        .is_none_or(|player| player.uri() != now.uri)
    {
        let still = crate::motion::reduced(ui.ctx());
        app.canvas_player = Some(crate::canvas::Player::new(&now.uri, video, still));
    }
    let place = CanvasPlace::in_window(rect);
    let region = place.region;
    let Some((texture, size)) = app
        .canvas_player
        .as_mut()
        .and_then(|player| player.frame(ui.ctx(), region, now.playing))
        .map(|texture| (texture.id(), texture.resolution_vec2()))
    else {
        return false;
    };
    art_backdrop(app, ui, rect);
    let painter = ui.painter().with_clip_rect(rect);
    let uv = cover_uv(region.size(), size);
    painter.add(place.mesh(texture, uv));
    let foot = Rect::from_x_y_ranges(
        rect.x_range(),
        rect.bottom() - rect.height() * 0.45..=rect.bottom(),
    );
    let shade = Color32::from_black_alpha(CANVAS_FOOT_SHADE);
    painter.add(widgets::vertical_gradient(
        foot,
        Color32::TRANSPARENT,
        shade,
    ));
    true
}

/// Whether the song's Canvas plays behind full screen lyrics.
fn canvas_showing(app: &App) -> bool {
    app.canvas_player
        .as_ref()
        .is_some_and(crate::canvas::Player::showing)
}

fn background(app: &mut App, ui: &mut egui::Ui, rect: Rect) {
    theme::apply_local(ui, &theme::Palette::dark());
    #[cfg(feature = "milkdrop")]
    if milkdrop_backdrop(app, ui, rect) {
        app.canvas_player = None;
        return;
    }
    if canvas_backdrop(app, ui, rect) {
        return;
    }
    art_backdrop(app, ui, rect);
}

/// The playing song's art behind the words, blurred and moving as Spicy
/// Lyrics moves it, or lying still for less motion. False while there is
/// no art to show.
fn art_backdrop(app: &mut App, ui: &mut egui::Ui, rect: Rect) -> bool {
    let art = app
        .now_playing()
        .and_then(|now| preferred_backdrop_art(now.art_small, now.art_url));
    let painter = ui.painter().with_clip_rect(rect);
    let image = app
        .lyrics_backdrop
        .texture(ui.ctx(), app.backend.art(), art.as_deref())
        .map(|texture| (texture.id(), texture.resolution_vec2()));
    // The art moves as Spicy Lyrics moves it, unless the system asks for
    // less motion: then it lies still, as before.
    if let Some((texture, _)) = image
        && !crate::motion::reduced(ui.ctx())
    {
        let playing = app.now_playing().is_some_and(|now| now.playing);
        drifting_art(&painter, rect, texture, drift_time(ui, playing));
        if playing && app.visualiser_fps().is_some() {
            ui.ctx().request_repaint_after(DRIFT_FRAME);
        }
        let veil = drift_veil(app.lyrics_backdrop.light());
        painter.rect_filled(rect, 0.0, Color32::from_black_alpha(veil));
        return true;
    }
    // Art that fills its picture is one layer the size of the window, already
    // as dark as it ends up. The art, a veil and a gradient were three, and
    // every frame draws them all again, whatever small thing moved.
    let (tint, veil) = backdrop_layers(image.map(|_| app.lyrics_backdrop.is_opaque()));
    if let (Some((texture, size)), Some(tint)) = (image, tint) {
        let uv = cover_uv(rect.size(), size);
        let tint = tint.map(Color32::from_gray);
        painter.add(shaded_image(texture, rect, uv, tint));
    }
    if let Some(veil) = veil {
        let [top, bottom] = veil.map(Color32::from_black_alpha);
        painter.add(widgets::vertical_gradient(rect, top, bottom));
    }
    image.is_some()
}

/// How often the moving art is drawn while the song plays.
const DRIFT_FRAME: std::time::Duration = std::time::Duration::from_millis(33);

/// The longest step the moving art takes between two frames, in seconds, so
/// it never leaps after the window was hidden.
const DRIFT_STEP: f64 = 0.1;

/// How far the moving art has come, in seconds, counted only while the song
/// plays: paused, it holds still even as the pointer or the words make the
/// view draw again.
#[derive(Clone, Copy, Default)]
struct DriftClock {
    /// The input clock at the last frame.
    last: Option<f64>,
    shown: f64,
}

impl DriftClock {
    fn tick(&mut self, now: f64, playing: bool) -> f64 {
        if playing && let Some(last) = self.last {
            self.shown += (now - last).clamp(0.0, DRIFT_STEP);
        }
        self.last = Some(now);
        self.shown
    }
}

fn drift_time(ui: &egui::Ui, playing: bool) -> f64 {
    let now = ui.input(|input| input.time);
    ui.ctx().data_mut(|data| {
        data.get_temp_mut_or_default::<DriftClock>(egui::Id::unique("lyrics-drift"))
            .tick(now, playing)
    })
}

/// How light the moving art is on average once veiled, from 0 to 1,
/// whatever the cover: about as light as Spicy Lyrics keeps its backdrop,
/// so its colours stay vivid and white words read over any of them.
const DRIFT_LIGHT: f32 = 0.4;
/// The least and the most black the veil lays over the art, out of 255.
const DRIFT_VEIL: [u8; 2] = [25, 170];

/// The black over the moving art, out of 255, for art `light` on average,
/// from 0 to 1.
fn drift_veil(light: f32) -> u8 {
    let keep = (DRIFT_LIGHT / light.max(0.01)).min(1.0);
    ((1.0 - keep) * 255.0)
        .round()
        .clamp(f32::from(DRIFT_VEIL[0]), f32::from(DRIFT_VEIL[1])) as u8
}

/// One copy of the blurred art in the moving backdrop.
struct Drift {
    /// Where its middle sits, as shares of the view's width and height.
    at: [f32; 2],
    /// How wide it is, as a share of the view's longer side.
    size: f32,
    /// Turns a minute; a negative number turns the other way.
    turns: f32,
    /// How strongly it shows, from 0 to 1.
    strength: f32,
}

/// The copies of the art, first to last. The first is a square wide enough
/// to cover the view however it turns; the others are discs that fade out
/// towards their rims, so no edge ever shows.
const DRIFTS: [Drift; 5] = [
    Drift {
        at: [0.5, 0.5],
        size: 1.6,
        turns: 1.4,
        strength: 1.0,
    },
    Drift {
        at: [0.15, 0.2],
        size: 1.0,
        turns: -2.0,
        strength: 0.9,
    },
    Drift {
        at: [0.85, 0.8],
        size: 1.1,
        turns: 1.6,
        strength: 0.85,
    },
    Drift {
        at: [0.8, 0.15],
        size: 0.75,
        turns: -2.6,
        strength: 0.75,
    },
    Drift {
        at: [0.25, 0.85],
        size: 0.8,
        turns: 2.2,
        strength: 0.75,
    },
];

/// The backdrop Spicy Lyrics draws behind the words: the blurred art
/// several times over at different sizes, each turning at its own pace and
/// wandering a little around its place, so the cover's colours drift and
/// mix. `time` is the clock in seconds.
fn drifting_art(painter: &egui::Painter, rect: Rect, texture: egui::TextureId, time: f64) {
    use std::f64::consts::TAU;
    let span = rect.width().max(rect.height());
    for (index, drift) in DRIFTS.iter().enumerate() {
        let angle = (time * f64::from(drift.turns) / 60.0 * TAU).rem_euclid(TAU) as f32;
        let at = pos2(
            rect.left() + rect.width() * drift.at[0],
            rect.top() + rect.height() * drift.at[1],
        );
        if index == 0 {
            painter.add(turned_square(
                texture,
                at,
                span * drift.size,
                angle,
                drift.strength,
            ));
        } else {
            let pace = 0.07 * (index as f64 + 1.0);
            let phase = (time * pace).rem_euclid(TAU) as f32;
            let wander = vec2(phase.sin(), (phase * 0.8 + index as f32).cos()) * span * 0.08;
            painter.add(soft_disc(
                texture,
                at + wander,
                span * drift.size / 2.0,
                angle,
                drift.strength,
            ));
        }
    }
}

/// `texture` on a square `side` wide around `center`, turned by `angle`.
fn turned_square(
    texture: egui::TextureId,
    center: egui::Pos2,
    side: f32,
    angle: f32,
    strength: f32,
) -> egui::Shape {
    let mut mesh = egui::Mesh::with_texture(texture);
    let color = Color32::WHITE.gamma_multiply(strength);
    let turn = egui::emath::Rot2::from_angle(angle);
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let offset = turn * vec2(x, y) * (side / 2.0);
        let uv = pos2((x + 1.0) / 2.0, (y + 1.0) / 2.0);
        mesh.vertices.push(egui::epaint::Vertex {
            pos: center + offset,
            uv,
            color,
        });
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    egui::Shape::mesh(mesh)
}

/// How many steps a disc of art is drawn around in.
const DISC_STEPS: u32 = 48;

/// A disc's rings from its middle out: how far out, as a share of its
/// radius, and how strongly the art shows there.
const DISC_RINGS: [(f32, f32); 3] = [(0.35, 1.0), (0.7, 0.45), (1.0, 0.0)];

/// The middle of `texture` on a disc of `radius` around `center`, turned by
/// `angle` and fading out towards the rim.
fn soft_disc(
    texture: egui::TextureId,
    center: egui::Pos2,
    radius: f32,
    angle: f32,
    strength: f32,
) -> egui::Shape {
    let mut mesh = egui::Mesh::with_texture(texture);
    let middle = pos2(0.5, 0.5);
    mesh.vertices.push(egui::epaint::Vertex {
        pos: center,
        uv: middle,
        color: Color32::WHITE.gamma_multiply(strength),
    });
    for (reach, shows) in DISC_RINGS {
        let color = Color32::WHITE.gamma_multiply(strength * shows);
        for step in 0..DISC_STEPS {
            let around = std::f32::consts::TAU * step as f32 / DISC_STEPS as f32;
            mesh.vertices.push(egui::epaint::Vertex {
                pos: center + egui::Vec2::angled(around) * radius * reach,
                uv: middle + egui::Vec2::angled(around + angle) * 0.5 * reach,
                color,
            });
        }
    }
    for step in 0..DISC_STEPS {
        let next = (step + 1) % DISC_STEPS;
        mesh.add_triangle(0, 1 + step, 1 + next);
        for ring in 0..DISC_RINGS.len() as u32 - 1 {
            let inner = 1 + ring * DISC_STEPS;
            let outer = inner + DISC_STEPS;
            mesh.add_triangle(inner + step, outer + step, outer + next);
            mesh.add_triangle(inner + step, outer + next, inner + next);
        }
    }
    egui::Shape::mesh(mesh)
}

/// How much of its light the backdrop keeps at the top of the view and at
/// the bottom. It darkens downwards, so the words and the player bar read
/// over any cover.
const BACKDROP_LIGHT: [f32; 2] = [135.0 / 255.0, 135.0 / 255.0 * 160.0 / 255.0];

/// The tint of the blurred art before anything darkens it.
const BACKDROP_ART: u8 = 180;

/// What the backdrop paints, each as its shade at the top and at the bottom
/// of the view: the tint of the blurred art, and black over the whole view.
///
/// `art` is whether the art fills its whole picture, `None` while there is
/// no art. Art that does is tinted as dark as the black would make it and
/// needs no black: one layer the size of the window instead of two. A cover
/// with see-through parts shows the window through them, which only the
/// black darkens, so it keeps its own tint and the black over it. Without
/// art the black lies over the bare window.
fn backdrop_layers(art: Option<bool>) -> (Option<[u8; 2]>, Option<[u8; 2]>) {
    let black = BACKDROP_LIGHT.map(|light| (255.0 * (1.0 - light)).round() as u8);
    match art {
        Some(true) => {
            let tint = |light: f32| (f32::from(BACKDROP_ART) * light).round() as u8;
            (Some(BACKDROP_LIGHT.map(tint)), None)
        }
        Some(false) => (Some([BACKDROP_ART; 2]), Some(black)),
        None => (None, Some(black)),
    }
}

/// `texture` over `rect`, cut to `uv` and tinted from `top` down to `bottom`.
fn shaded_image(
    texture: egui::TextureId,
    rect: Rect,
    uv: Rect,
    [top, bottom]: [Color32; 2],
) -> egui::Shape {
    let mut mesh = egui::Mesh::with_texture(texture);
    for (pos, uv, color) in [
        (rect.left_top(), uv.left_top(), top),
        (rect.right_top(), uv.right_top(), top),
        (rect.right_bottom(), uv.right_bottom(), bottom),
        (rect.left_bottom(), uv.left_bottom(), bottom),
    ] {
        mesh.vertices.push(egui::epaint::Vertex { pos, uv, color });
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    egui::Shape::mesh(mesh)
}

fn cover_uv(view: egui::Vec2, image: egui::Vec2) -> Rect {
    let ratio = (view.x / view.y.max(1.0)) / (image.x / image.y.max(1.0));
    let size = if ratio > 1.0 {
        vec2(1.0, 1.0 / ratio)
    } else {
        vec2(ratio, 1.0)
    };
    Rect::from_center_size(pos2(0.5, 0.5), size)
}

fn fullscreen_header(app: &mut App, ui: &mut egui::Ui) {
    let palette = theme::Palette::dark();
    ui.horizontal(|ui| {
        theme::text(
            ui,
            gettext(app.locale, "Lyrics"),
            theme::bold(18.0),
            palette.text,
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if theme::icon_button(
                ui,
                Icon::Shrink,
                18.0,
                palette.text,
                palette.text,
                &gettext(app.locale, "Leave full screen (Esc)"),
            )
            .clicked()
            {
                app.actions.push(Action::SetLyricsFullscreen(false));
            }
            let loaded = matches!(&app.lyrics, Loadable::Loaded(Some(_)));
            if loaded
                && !app.lyrics_following
                && theme::pill_button(
                    ui,
                    &palette,
                    &pgettext(app.locale, "lyrics", "Follow"),
                    false,
                )
                .clicked()
            {
                app.actions.push(Action::FollowLyrics);
            }
        });
    });
}

/// The narrow full-screen heading: the cover at 52 points with its title and
/// artists beside it, clickable like the wide view's, above the words.
fn track_heading(app: &mut App, ui: &mut egui::Ui) {
    if let Some(now) = app.now_playing() {
        ui.horizontal(|ui| {
            let size = 52.0;
            let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
            widgets::playing_cover(
                ui,
                &theme::Palette::dark(),
                app.backend.art(),
                "lyrics-heading",
                app.small_art(&now, size),
                rect,
                4.0,
            );
            let art = now.art_url.is_some() || now.art_small.is_some();
            cover_opens_immersive(app, ui, rect, art);
            ui.vertical(|ui| {
                clickable_track_text(
                    app,
                    ui,
                    &now,
                    theme::regular(13.0),
                    Color32::from_gray(235),
                    Align::Min,
                );
                if let Some(plays) = plays_line(app, &now) {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(plays)
                                .font(theme::regular(12.0))
                                .color(Color32::from_gray(210)),
                        )
                        .truncate(),
                    );
                }
            });
        });
    }
}

fn fullscreen_contents(app: &mut App, ui: &mut egui::Ui, size: f32) {
    let palette = theme::Palette::dark();
    let Some(now) = app.now_playing() else {
        widgets::empty_state(
            ui,
            &palette,
            Icon::Mic,
            &gettext(app.locale, "Nothing playing"),
            &gettext(app.locale, "Play a song to see its lyrics."),
        );
        return;
    };
    let lyrics = match &app.lyrics {
        Loadable::NotLoaded | Loadable::Loading => {
            widgets::loading_row(ui, &palette, app.locale);
            return;
        }
        Loadable::Failed(error) => {
            let message = gettext(
                app.locale,
                // Translators: Keep {error} unchanged. It is the original failure detail.
                "Couldn't fetch the lyrics: {error}",
            )
            .replace("{error}", error);
            ui.add_space(8.0);
            theme::text(ui, message, theme::regular(13.0), palette.text);
            ui.add_space(8.0);
            if theme::pill_button(ui, &palette, &gettext(app.locale, "Try again"), false).clicked()
            {
                app.actions.push(Action::RetryLyrics);
            }
            return;
        }
        Loadable::Loaded(None) => {
            widgets::empty_state(
                ui,
                &palette,
                Icon::Mic,
                &gettext(app.locale, "No lyrics"),
                &gettext(app.locale, "No lyrics found for this track."),
            );
            return;
        }
        Loadable::Loaded(Some(lyrics)) if lyrics.instrumental => {
            widgets::empty_state(
                ui,
                &palette,
                Icon::Music,
                &gettext(app.locale, "Instrumental"),
                &gettext(app.locale, "No timed lyrics for this track."),
            );
            return;
        }
        Loadable::Loaded(Some(lyrics)) => lyrics.clone(),
    };

    let active = lyrics.active_line(now.position_ms);
    let position = lyrics_position(lyrics.synced, active, now.position_ms, now.duration_ms);
    // A Follow click resets the remembered position after drawing. Other frames
    // record the shown position before any line-click action restores following.
    if !app
        .actions
        .iter()
        .any(|action| matches!(action, Action::FollowLyrics))
    {
        app.actions.push(Action::LyricsLineShown(position));
    }
    let viewport = ui.available_rect_before_wrap();
    let manual_scroll = ui.rect_contains_pointer(viewport)
        && ui.input(|input| {
            input.smooth_scroll_delta.y != 0.0
                || (input.pointer.primary_down() && input.pointer.delta().y != 0.0)
        });
    let following = app.lyrics_following && !manual_scroll;
    let follow = following && app.lyrics_line_shown != Some(position);
    let animation = crate::motion::scroll(ui.ctx(), 0.6);
    let gap = (size * FULLSCREEN_LINE_GAP).round();
    let stepped = crate::motion::reduced(ui.ctx());
    // A pause in the singing long enough for the dots, if one is under way.
    let pause = if lyrics.synced {
        pause_now(&lyrics, now.position_ms)
    } else {
        None
    };
    if pause.is_none() {
        forget_shown_pause(ui.ctx());
    }
    // Spicy Lyrics' white: the words being sung in full, the rest in shades
    // of it, so the moving art shows through them.
    let white = palette.text;
    ui.spacing_mut().scroll.fade.strength = 0.0;
    egui::ScrollArea::vertical()
        .id_salt(("fullscreen-lyrics-scroll", &now.uri))
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Before the first line there is nothing to highlight, so the
            // panel sits at the top rather than wherever it was left.
            if follow && lyrics.synced && active.is_none() {
                let top = ui.cursor().min;
                ui.scroll_to_rect_animation(
                    egui::Rect::from_min_size(top, egui::vec2(1.0, 1.0)),
                    Some(Align::Min),
                    animation,
                );
            }
            // Room for the first line to sit where a sung line sits.
            let padding = if lyrics.synced {
                (viewport.height() * FULLSCREEN_SUNG_LINE_AT - size).max(12.0)
            } else {
                12.0
            };
            ui.add_space(padding);
            // Where the line being sung and the last line end, for the room
            // the last line needs below it.
            let mut sung_center = None;
            let mut sung_height = 0.0;
            let mut last_bottom = 0.0;
            let mut filling = Filling::default();
            for (index, line) in lyrics.lines.iter().enumerate() {
                // The dots of a pause before this line, while it lasts.
                if lyrics.synced
                    && let Some(span) = pause_before(&lyrics, index)
                {
                    let here = pause == Some(index);
                    let id = egui::Id::unique("lyrics-pause").with((&now.uri, index));
                    if let Some(rect) = pause_dots(ui, id, here, span, now.position_ms, size, white)
                    {
                        if here {
                            sung_center = Some(rect.center().y);
                            sung_height = rect.height();
                            if following && first_shown(ui.ctx(), id) {
                                show_sung_line(ui, rect, FULLSCREEN_SUNG_LINE_AT, Some(animation));
                            }
                        }
                        last_bottom = rect.bottom();
                        ui.add_space(gap);
                    }
                }
                // Through a pause after its end, a line is no longer sung.
                let is_active = active == Some(index) && pause != Some(index + 1);
                if lyrics.synced && line.text.is_empty() {
                    // A timed line with no words is the band playing on.
                    let from = line.at_ms.unwrap_or_default();
                    let to = lyrics.lines[index + 1..]
                        .iter()
                        .find_map(|line| line.at_ms)
                        .unwrap_or(from + PAUSE_MS);
                    let id = egui::Id::unique("lyrics-pause").with((&now.uri, index, "line"));
                    if let Some(rect) =
                        pause_dots(ui, id, is_active, (from, to), now.position_ms, size, white)
                    {
                        if is_active {
                            sung_center = Some(rect.center().y);
                            sung_height = rect.height();
                            if follow {
                                show_sung_line(ui, rect, FULLSCREEN_SUNG_LINE_AT, Some(animation));
                            }
                        }
                        last_bottom = rect.bottom();
                        ui.add_space(gap);
                    }
                    continue;
                }
                // The other voice of a duet can still be singing its line.
                let sung_now = is_active || lyrics.still_sung(index, now.position_ms);
                let lit = ui.ctx().animate_bool_with_time(
                    egui::Id::unique("lyric-line").with(("fullscreen", &now.uri, index)),
                    sung_now,
                    crate::motion::seconds(ui.ctx(), 0.3),
                );
                // Lines already sung are a shade brighter than those to come,
                // which go out of focus the further off they are, as long as
                // the view follows the song.
                let ahead = active.is_none_or(|active| index > active);
                let rest = white.gamma_multiply(if ahead { STILL_TO_COME } else { SUNG_ALREADY });
                let lines_off = active.map_or(index + 1, |active| index.saturating_sub(active));
                let focus = if lyrics.synced && following && ahead && !sung_now {
                    (lines_off as f32 * OUT_OF_FOCUS).min(MOST_OUT_OF_FOCUS) * size
                } else {
                    0.0
                };
                let blur = ui.ctx().animate_value_with_time(
                    egui::Id::unique("lyric-focus").with((&now.uri, index)),
                    focus,
                    crate::motion::seconds(ui.ctx(), 0.4),
                );
                let (unsung, sung) = if lyrics.synced {
                    (
                        blend(rest, white.gamma_multiply(BEING_SUNG), lit),
                        blend(rest, white, lit),
                    )
                } else {
                    (white, white)
                };
                let wrap = ui.available_width();
                let font = theme::bold(size);
                // Untimed words have nowhere to jump to, but a click on them
                // is still on a line, so it must not reach the backdrop.
                let sense = Sense::click();
                let karaoke = lyrics.synced && super::karaoke::fills(line);
                let text = line.text.as_str();
                let galley = if karaoke {
                    super::karaoke::layout(ui.painter(), text, font, wrap, line.opposite)
                } else {
                    crate::bidi::layout(ui.painter(), text, font, sung, wrap, usize::MAX, None)
                };
                let backing = (karaoke && !line.background.is_empty()).then(|| {
                    super::karaoke::layout(
                        ui.painter(),
                        &line.background_text(),
                        theme::bold((size * FULLSCREEN_BACKING).round()),
                        wrap,
                        line.opposite,
                    )
                });
                let backing_gap = size * super::karaoke::BACKING_GAP;
                let open = backing_open(lit, stepped);
                let height = galley.size().y
                    + backing
                        .as_ref()
                        .map_or(0.0, |backing| (backing_gap + backing.size().y) * open);
                // Lines fade out towards the edges of the view.
                let center = ui.cursor().top() + height * 0.5;
                let edge = ((center - viewport.top()).min(viewport.bottom() - center)
                    / (size * 2.5))
                    .clamp(0.0, 1.0);
                // Lines still to come catch up with the view one after
                // another, the further off the later.
                let behind = lag(
                    ui.ctx(),
                    egui::Id::unique("lyric-lag").with((&now.uri, index)),
                    ui.cursor().top(),
                    lines_off,
                    lyrics.synced && following && ahead && !stepped,
                );
                let shift = egui::emath::TSTransform::from_translation(vec2(0.0, behind));
                let response = ui
                    .with_visual_transform(shift, |ui| {
                        ui.scope(|ui| {
                            ui.multiply_opacity(edge * edge * (3.0 - 2.0 * edge));
                            if karaoke {
                                let motion = lit
                                    * if line.estimated {
                                        ESTIMATED_MOTION
                                    } else {
                                        1.0
                                    };
                                let words = super::karaoke::Look {
                                    unsung,
                                    sung,
                                    motion,
                                    blur,
                                    stepped,
                                    letters: !line.estimated,
                                };
                                // Backing vocals stand a little behind the words.
                                let backing_look = super::karaoke::Look {
                                    unsung: unsung.gamma_multiply(0.85 * open),
                                    sung: sung.gamma_multiply(0.9 * open),
                                    motion: motion * 0.6,
                                    ..words
                                };
                                Sung {
                                    line,
                                    position_ms: now.position_ms,
                                    words,
                                    backing: backing_look,
                                    backing_open: open,
                                }
                                .show(
                                    ui,
                                    &galley,
                                    backing.as_ref(),
                                    backing_gap,
                                    sense,
                                )
                            } else {
                                ui.add(egui::Label::new(galley).sense(sense))
                            }
                        })
                        .inner
                    })
                    .inner;
                if karaoke && sung_now {
                    filling.note(line, now.position_ms);
                }
                let rect = response.rect;
                if is_active {
                    sung_center = Some(rect.center().y);
                    sung_height = rect.height();
                }
                last_bottom = rect.bottom();
                if lyrics.synced
                    && response.clicked()
                    && let Some(at_ms) = line.at_ms
                {
                    app.actions.push(Action::Seek(at_ms));
                    app.actions.push(Action::FollowLyrics);
                }
                if is_active && follow {
                    show_sung_line(ui, rect, FULLSCREEN_SUNG_LINE_AT, Some(animation));
                }
                ui.add_space(gap);
            }
            // The dots breathe while they show; no frames while nobody can
            // see the window.
            let moving = now.playing && app.visualiser_fps().is_some();
            if pause.is_some() && moving && !stepped {
                ui.ctx().request_repaint_after(super::karaoke::FILL_FRAME);
            }
            filling.repaint(ui.ctx(), moving, stepped, now.position_ms);
            for (credit, link) in credits(app.locale, &lyrics) {
                let response = ui.add(
                    egui::Label::new(
                        egui::RichText::new(credit)
                            .font(theme::regular(14.0))
                            .color(palette.text.gamma_multiply(0.6)),
                    )
                    .wrap()
                    .sense(Sense::click()),
                );
                follow_credit(ui, &response, link);
                last_bottom = response.rect.bottom();
            }
            // Words without timing can only be followed by the clock: sit
            // at the part of the text the song is probably at.
            if follow && !lyrics.synced {
                show_unsynced_position(
                    ui,
                    viewport.height(),
                    now.position_ms,
                    now.duration_ms,
                    Some(animation),
                );
            }
            // Room for the last line to rise to where a sung line sits, only
            // as far as the line being sung still has to rise.
            ui.add_space(end_room(
                viewport.height(),
                FULLSCREEN_SUNG_LINE_AT,
                lyrics.synced,
                sung_height,
                content_below_sung_line(sung_center, last_bottom, gap),
            ));
        });
    // Scrolling by hand means the reader wants to look elsewhere for a
    // while; the view picks the song back up on its own, or at once with
    // the Follow button in the corner.
    follow_after_reading(app, ui.ctx(), manual_scroll, now.playing);
    // The next line starts, or a pause begins after one ends.
    if now.playing
        && lyrics.synced
        && let Some(next) = lyrics
            .lines
            .iter()
            .flat_map(|line| [line.at_ms, line.end_ms])
            .flatten()
            .filter(|at| *at > now.position_ms)
            .min()
    {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(u64::from(
                next - now.position_ms,
            )));
    }
}

/// The pause before line `index` that the dots stand for, from when to
/// when, as Spicy Lyrics shows one: from the start of the song to a first
/// line that starts late, or from the end of a line to a next line that
/// starts long after it. Only a line timed word by word knows where it ends,
/// so only after one does a gap show the dots; a gap in lines timed as a
/// whole is a line without words, which shows its own.
fn pause_before(lyrics: &crate::lyrics::Lyrics, index: usize) -> Option<(u32, u32)> {
    let line = lyrics.lines.get(index)?;
    if line.text.is_empty() {
        return None;
    }
    let to = line.at_ms?;
    let from = match index.checked_sub(1) {
        None => 0,
        Some(previous) => {
            let previous = &lyrics.lines[previous];
            if previous.text.is_empty() || previous.estimated {
                return None;
            }
            previous.end_ms?
        }
    };
    (to.saturating_sub(from) >= PAUSE_MS).then_some((from, to))
}

/// The line that a pause under way at `position_ms` comes before.
fn pause_now(lyrics: &crate::lyrics::Lyrics, position_ms: u32) -> Option<usize> {
    (0..lyrics.lines.len()).find(|index| {
        pause_before(lyrics, *index).is_some_and(|(from, to)| (from..to).contains(&position_ms))
    })
}

/// Where the pause last scrolled to is remembered.
fn shown_pause_id() -> egui::Id {
    egui::Id::unique("lyrics-pause-shown")
}

/// Whether the pause `id` shows for the first time since another did: the
/// view scrolls to it once, and the reader may scroll away from it.
fn first_shown(ctx: &egui::Context, id: egui::Id) -> bool {
    ctx.data_mut(|data| {
        let shown = data.get_temp_mut_or(shown_pause_id(), egui::Id::NULL);
        let first = *shown != id;
        *shown = id;
        first
    })
}

/// No pause is under way, so the next one is shown afresh.
fn forget_shown_pause(ctx: &egui::Context) {
    ctx.data_mut(|data| data.remove::<egui::Id>(shown_pause_id()));
}

/// The three dots Spicy Lyrics shows through a pause in the singing, from
/// the first of `span` to the second: they open while the pause lasts,
/// light up one after another as it goes, breathe, and swell as the words
/// come back. `None` while closed, when they take no room.
fn pause_dots(
    ui: &mut egui::Ui,
    id: egui::Id,
    here: bool,
    (from, to): (u32, u32),
    position_ms: u32,
    size: f32,
    color: Color32,
) -> Option<Rect> {
    let open = ui
        .ctx()
        .animate_bool_with_time(id, here, crate::motion::seconds(ui.ctx(), 0.45));
    if open <= 0.0 {
        return None;
    }
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), size * 1.2 * open),
        Sense::hover(),
    );
    let through = if to > from {
        (position_ms.saturating_sub(from) as f32 / (to - from) as f32).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let breath = if crate::motion::reduced(ui.ctx()) {
        1.0
    } else {
        let time = ui.input(|input| input.time) as f32;
        1.0 + 0.08 * (time * std::f32::consts::TAU / 2.4).sin()
    };
    let swell = 1.0 + 0.3 * (1.0 - (to.saturating_sub(position_ms) as f32 / 500.0).min(1.0));
    let dot = size * 0.2;
    let radius = dot * open * breath * swell;
    for at in 0..3 {
        let lit = (through * 3.0 - at as f32).clamp(0.0, 1.0);
        let center = pos2(
            rect.left() + dot * 1.4 + at as f32 * dot * 3.0,
            rect.center().y,
        );
        ui.painter().circle_filled(
            center,
            radius,
            color.gamma_multiply((0.3 + 0.7 * lit) * open),
        );
    }
    Some(rect)
}

#[cfg(test)]
mod tests {
    use super::{fullscreen_content_width, preferred_backdrop_art};

    /// A Canvas sits a little in from the window's edges, with the moving
    /// art showing round it, and is sharp only well left of the words: half
    /// faded at most where they begin, so they stay easy to read.
    #[test]
    fn the_canvas_sits_inset_and_fades_before_the_words() {
        use egui::{Pos2, Rect, vec2};
        for size in [
            vec2(1280.0, 800.0),
            vec2(2000.0, 1118.0),
            vec2(3840.0, 2160.0),
        ] {
            let window = Rect::from_min_size(Pos2::ZERO, size);
            let place = super::CanvasPlace::in_window(window);
            let region = place.region;
            for gap in [
                region.left() - window.left(),
                region.top() - window.top(),
                window.bottom() - region.bottom(),
            ] {
                assert!(
                    (10.0..=20.0).contains(&gap),
                    "{size:?}: a thin band, not {gap}"
                );
            }
            let words = super::Stage::beside(window).words;
            assert!(
                place.solid < words.left(),
                "{size:?}: sharp only left of the words"
            );
            let over_words = place.alpha_at(words.left());
            assert!(
                over_words <= 0.5,
                "{size:?}: {over_words} where the words begin"
            );
            assert_eq!(place.alpha_at(region.right()), 0.0);

            // The mesh covers the region, clear along every edge so the
            // video comes in softly from the art, and whole in its middle.
            let mesh = place.mesh(
                egui::TextureId::default(),
                Rect::from_min_size(Pos2::ZERO, vec2(1.0, 1.0)),
            );
            assert!(mesh.is_valid());
            let bounds = mesh.calc_bounds();
            assert!((bounds.left() - region.left()).abs() < 0.01);
            assert!((bounds.right() - region.right()).abs() < 0.01);
            for vertex in &mesh.vertices {
                let edge = vertex.pos.x == region.left()
                    || vertex.pos.x == region.right()
                    || vertex.pos.y == region.top()
                    || vertex.pos.y == region.bottom();
                assert_eq!(edge, vertex.color.a() == 0, "{size:?}: {vertex:?}");
            }
            assert!(
                (40.0..=140.0).contains(&place.feather),
                "{size:?}: a soft edge"
            );
        }
    }

    /// The first copy of the moving art covers the whole view however it
    /// has turned, in a wide window and a tall one, so the window never
    /// shows through at a corner.
    #[test]
    fn the_moving_art_always_covers_the_view() {
        for size in [egui::vec2(1920.0, 1080.0), egui::vec2(700.0, 1000.0)] {
            let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), size);
            let drift = &super::DRIFTS[0];
            let side = rect.width().max(rect.height()) * drift.size;
            for step in 0..64 {
                let angle = std::f32::consts::TAU * step as f32 / 64.0;
                let shape = super::turned_square(
                    egui::TextureId::default(),
                    rect.center(),
                    side,
                    angle,
                    1.0,
                );
                let egui::Shape::Mesh(mesh) = shape else {
                    panic!("the art is a mesh");
                };
                // Each corner of the view, turned back into the square's own
                // frame, lies within it.
                for corner in [
                    rect.left_top(),
                    rect.right_top(),
                    rect.right_bottom(),
                    rect.left_bottom(),
                ] {
                    let local = egui::emath::Rot2::from_angle(-angle) * (corner - rect.center());
                    assert!(
                        local.x.abs() <= side / 2.0 && local.y.abs() <= side / 2.0,
                        "{size:?} at {angle}"
                    );
                }
                assert_eq!(mesh.vertices.len(), 4);
            }
        }
    }

    /// The art moves only while the song plays, and never leaps: paused, a
    /// frame drawn for the pointer leaves it where it was, and a long gap
    /// between frames counts as one short step.
    #[test]
    fn the_moving_art_holds_still_while_paused() {
        let mut clock = super::DriftClock::default();
        assert_eq!(clock.tick(10.0, true), 0.0);
        assert!((clock.tick(10.05, true) - 0.05).abs() < 1e-9);
        assert!((clock.tick(12.0, false) - 0.05).abs() < 1e-9);
        assert!((clock.tick(20.0, false) - 0.05).abs() < 1e-9);
        let after_gap = clock.tick(25.0, true);
        assert!((after_gap - 0.05 - super::DRIFT_STEP).abs() < 1e-9);
    }

    /// A disc of art is strongest in its middle and fades to nothing at its
    /// rim, so its edge never shows.
    #[test]
    fn a_disc_of_art_fades_out_at_its_rim() {
        let shape = super::soft_disc(
            egui::TextureId::default(),
            egui::pos2(0.0, 0.0),
            100.0,
            0.3,
            0.8,
        );
        let egui::Shape::Mesh(mesh) = shape else {
            panic!("the art is a mesh");
        };
        let middle = mesh.vertices[0].color;
        assert_eq!(middle, egui::Color32::WHITE.gamma_multiply(0.8));
        let rim = &mesh.vertices[mesh.vertices.len() - super::DISC_STEPS as usize..];
        assert!(
            rim.iter()
                .all(|vertex| vertex.color == egui::Color32::TRANSPARENT)
        );
        assert!(
            rim.iter()
                .all(|vertex| (vertex.pos.to_vec2().length() - 100.0).abs() < 0.01)
        );
    }

    /// The room past the last line is only what the centre of the line being
    /// sung still needs to reach its place: none when the lines below already
    /// fill the view, and more as they run out.
    #[test]
    fn room_after_the_sung_line_is_only_what_it_still_needs() {
        let h = 1000.0;
        let at = super::SUNG_LINE_AT;
        assert_eq!(super::room_after_sung_line(h, at, 100.0, None), 0.0);
        assert_eq!(super::room_after_sung_line(h, at, 100.0, Some(5000.0)), 0.0);
        // From a centre 400 to a last bottom 900, plus the 27 gap, the
        // room left under a 100-tall row is 273.
        let below = super::content_below_sung_line(Some(400.0), 900.0, 27.0);
        assert_eq!(below, Some(527.0));
        assert_eq!(super::room_after_sung_line(h, at, 100.0, below), 273.0);
    }

    /// A row too tall for the follow position to let it rise is clamped to
    /// the top, so its room is measured from there rather than 20% down.
    #[test]
    fn a_tall_sung_row_does_not_need_room_above_its_clamped_follow() {
        let h = 1000.0;
        // A 600-tall final row: above clamps to zero, so only the 300 below
        // its centre and the 27 gap need room.
        let at = super::SUNG_LINE_AT;
        let below = super::content_below_sung_line(Some(300.0), 600.0, 27.0);
        assert_eq!(super::above_sung_line(h, at, 600.0), 0.0);
        assert_eq!(below, Some(327.0));
        assert_eq!(super::room_after_sung_line(h, at, 600.0, below), 373.0);
        // A short row still rises to SUNG_LINE_AT.
        assert_eq!(super::above_sung_line(h, at, 100.0), 150.0);
    }

    /// Words without timing have no sung line to raise, so both views keep a
    /// small floor at the end instead of 80% of the view.
    #[test]
    fn untimed_lyrics_leave_only_the_small_end_floor() {
        let h = 1000.0;
        let at = super::SUNG_LINE_AT;
        assert_eq!(super::end_room(h, at, false, 0.0, None), 60.0);
        assert_eq!(super::end_room(h, at, false, 0.0, Some(900.0)), 60.0);
        assert_ne!(
            super::end_room(h, at, false, 0.0, None),
            h * (1.0 - super::SUNG_LINE_AT)
        );
        // The timed path still returns what the sung line needs.
        assert_eq!(super::end_room(h, at, true, 100.0, Some(527.0)), 273.0);
    }

    /// A lyric line laid out at `size` points.
    fn line(ui: &egui::Ui, size: f32) -> std::sync::Arc<egui::Galley> {
        line_of(ui, "Words of a song", size)
    }

    /// `text` as a lyric line laid out at `size` points.
    fn line_of(ui: &egui::Ui, text: &str, size: f32) -> std::sync::Arc<egui::Galley> {
        crate::bidi::layout(
            ui.painter(),
            text,
            crate::theme::bold(size),
            egui::Color32::WHITE,
            f32::INFINITY,
            usize::MAX,
            None,
        )
    }

    /// What the font atlas holds after a pass that draws `pass`.
    fn atlas_after(ctx: &egui::Context, pass: impl Fn(&egui::Ui)) -> egui::ColorImage {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| pass(ui));
        output.textures_delta.clear();
        ctx.fonts(|fonts| fonts.image())
    }

    /// Syllables of `text`, a word each, `length` milliseconds apiece.
    fn timed(text: &str, length: u32) -> Vec<crate::lyrics::Syllable> {
        text.split_inclusive(' ')
            .enumerate()
            .map(|(index, word)| crate::lyrics::Syllable {
                start_ms: index as u32 * length,
                end_ms: (index as u32 + 1) * length,
                text: word.to_string(),
            })
            .collect()
    }

    /// Full screen's look for a line, moving and out of focus as asked.
    fn moving(motion: f32, blur: f32) -> super::super::karaoke::Look {
        super::super::karaoke::Look {
            unsung: egui::Color32::GRAY,
            sung: egui::Color32::WHITE,
            motion,
            blur,
            stepped: false,
            letters: true,
        }
    }

    /// Words that rise, grow, glow and go out of focus are made of the
    /// letters already in the font atlas: drawing them never asks it for a
    /// size of its own, which would fill it with letters used once (#954).
    #[test]
    fn a_moving_line_adds_no_letters_to_the_font_atlas() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        // Fonts set on a context take effect from its next pass.
        ctx.run_ui(egui::RawInput::default(), |_| {})
            .textures_delta
            .clear();
        let text = "Words of a song";
        let laid_out = |ui: &egui::Ui| {
            super::super::karaoke::layout(
                ui.painter(),
                text,
                crate::theme::bold(30.0),
                f32::INFINITY,
                false,
            )
        };
        let before = atlas_after(&ctx, |ui| {
            let _galley = laid_out(ui);
        });
        let after = atlas_after(&ctx, |ui| {
            let galley = laid_out(ui);
            let words = timed(text, 700);
            for position in (0..3_500).step_by(100) {
                let blur = (position % 700) as f32 / 100.0;
                super::super::karaoke::paint(
                    ui.painter(),
                    egui::Pos2::ZERO,
                    &galley,
                    &words,
                    position,
                    &moving(1.0, blur),
                );
            }
        });
        assert!(before == after, "a moving line added letters");
        let resized = atlas_after(&ctx, |ui| {
            let _galley = line(ui, 31.5);
        });
        assert!(after != resized, "a size of its own adds its letters");
    }

    /// Whether every letter `galley` draws has its middle inside the span
    /// its glyph says it takes.
    fn letters_in_place(galley: &egui::Galley) -> bool {
        galley.rows.iter().all(|placed| {
            let row = &placed.row;
            row.glyphs.iter().all(|glyph| {
                if glyph.uv_rect.is_nothing() {
                    return true;
                }
                let first = glyph.first_vertex as usize;
                let quad = &row.visuals.mesh.vertices[first..first + 4];
                let middle = quad.iter().map(|vertex| vertex.pos.x).sum::<f32>() / 4.0;
                (glyph.pos.x..=glyph.max_x()).contains(&middle)
            })
        })
    }

    /// A moving word's glyphs say where its letters now are. An emoji's
    /// picture is painted from its glyph, so on a rising word it would
    /// otherwise stay where the emoji was laid out.
    #[test]
    fn a_moving_line_keeps_each_glyph_under_its_letter() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        // Fonts set on a context take effect from its next pass.
        ctx.run_ui(egui::RawInput::default(), |_| {})
            .textures_delta
            .clear();
        let text = "Words of a song that goes on \u{1F600} and on";
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let galley = super::super::karaoke::layout(
                ui.painter(),
                text,
                crate::theme::bold(30.0),
                f32::INFINITY,
                false,
            );
            assert!(letters_in_place(&galley), "as laid out");
            // "song", then the emoji, then "and" held long enough to lift
            // its letters one by one.
            let mut words = timed(text, 400);
            words[8].end_ms += 1_200;
            for position in [1_500, 2_900, 3_700] {
                super::super::karaoke::paint(
                    ui.painter(),
                    egui::Pos2::ZERO,
                    &galley,
                    &words,
                    position,
                    &moving(1.0, 0.0),
                );
            }
        });
        output.textures_delta.clear();
        let painted: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(shape) if shape.galley.job.text == text => {
                    Some(shape.galley.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(painted.len(), 3);
        for galley in &painted {
            assert!(letters_in_place(galley), "moved");
        }
    }

    /// Full screen lays the cover and the words out as Spicy Lyrics does:
    /// the cover a third of the width across, a quarter of the way in and
    /// centred with what is under it, and the words from just short of the
    /// middle, in letters that come in even sizes as the window changes.
    #[test]
    fn the_cover_and_the_words_sit_where_spicy_lyrics_puts_them() {
        let room = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 900.0));
        let stage = super::Stage::beside(room);
        assert!((stage.cover.width() - 512.0).abs() < 0.5, "{stage:?}");
        assert!((stage.cover.center().x - 416.0).abs() < 0.5, "{stage:?}");
        let block = stage.cover.height() * (1.0 + super::UNDER_COVER);
        assert!(
            (stage.cover.top() + block / 2.0 - 450.0).abs() < 0.5,
            "centred with what is under it: {stage:?}"
        );
        assert!((stage.words.left() - 761.6).abs() < 0.5, "{stage:?}");
        assert!((stage.words.right() - 1488.0).abs() < 0.5, "{stage:?}");
        assert_eq!(stage.words.height(), 900.0);
        assert_eq!(stage.size, 40.0);
        for width in [1000.0, 1001.0, 1279.0, 1280.0, 2560.0, 4000.0] {
            let room = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 800.0));
            let size = super::Stage::beside(room).size;
            assert_eq!(size % 2.0, 0.0, "{width}: {size}");
            assert!((22.0..=64.0).contains(&size), "{width}: {size}");
        }
        assert_eq!(super::Stage::alone(room).center().x, 800.0);
    }

    /// The moving art is veiled as much as it needs: a light cover down to
    /// Spicy Lyrics' lightness, a dark one only a little.
    #[test]
    fn the_moving_art_is_veiled_down_to_one_lightness() {
        assert_eq!(super::drift_veil(0.1), super::DRIFT_VEIL[0]);
        let veiled = |art: f32| art * (1.0 - f32::from(super::drift_veil(art)) / 255.0);
        for art in [0.5, 0.6, 0.8, 1.0] {
            assert!((veiled(art) - super::DRIFT_LIGHT).abs() < 0.01, "{art}");
        }
    }

    /// Scrolling stops following at once and for as long as the reader keeps
    /// scrolling; left alone while the song plays, the view follows again,
    /// and a paused song waits.
    #[test]
    fn following_picks_up_again_a_while_after_scrolling() {
        use super::Reading;
        let read = super::READING_FOR;
        assert_eq!(
            super::reading(10.0, true, true, true, None),
            Reading::Stop(10.0 + read)
        );
        assert_eq!(
            super::reading(11.0, true, false, true, Some(10.0 + read)),
            Reading::Stop(11.0 + read)
        );
        let until = Some(11.0 + read);
        assert_eq!(
            super::reading(12.0, false, false, true, until),
            Reading::Wait(11.0 + read)
        );
        assert_eq!(
            super::reading(11.0 + read, false, false, true, until),
            Reading::Follow
        );
        assert_eq!(
            super::reading(20.0, false, false, false, until),
            Reading::Nothing
        );
        assert_eq!(
            super::reading(20.0, false, true, true, until),
            Reading::Nothing
        );
        assert_eq!(
            super::reading(20.0, false, false, true, None),
            Reading::Nothing
        );
    }

    /// The dots stand for a late first line and for a long gap after a line
    /// whose end is known, never after a line timed only as a whole.
    #[test]
    fn pauses_show_before_a_late_first_line_and_after_a_known_end() {
        use crate::lyrics::{Line, Lyrics, Source, Syllable};
        let sung = |start_ms: u32, end_ms: u32, text: &str| {
            let words = vec![Syllable {
                start_ms,
                end_ms,
                text: text.into(),
            }];
            Line::sung(None, None, words, Vec::new(), false).unwrap()
        };
        let lyrics = Lyrics::timed(
            vec![
                sung(8_000, 9_000, "One"),
                sung(9_500, 10_000, "Two"),
                sung(20_000, 21_000, "Three"),
            ],
            Source::Amll,
        )
        .unwrap();
        assert_eq!(super::pause_before(&lyrics, 0), Some((0, 8_000)));
        assert_eq!(super::pause_before(&lyrics, 1), None, "half a second");
        assert_eq!(super::pause_before(&lyrics, 2), Some((10_000, 20_000)));
        assert_eq!(super::pause_now(&lyrics, 4_000), Some(0));
        assert_eq!(super::pause_now(&lyrics, 9_200), None);
        assert_eq!(super::pause_now(&lyrics, 15_000), Some(2));
        let whole = Lyrics::timed(
            vec![Line::at(Some(1_000), "One"), Line::at(Some(30_000), "Two")],
            Source::Lrclib,
        )
        .unwrap()
        .with_estimated_words();
        assert_eq!(super::pause_before(&whole, 1), None);
    }

    /// The backdrop is one layer as dark as the three it was: the art at 180
    /// of 255, under black at 120, under a gradient to black that reached 95
    /// at the bottom. Without art the same black lies over the bare window.
    #[test]
    fn the_backdrop_is_one_layer_as_dark_as_the_three_it_was() {
        let veiled = 1.0 - 120.0 / 255.0;
        let shaded = veiled * (1.0 - 95.0 / 255.0);
        let (tint, veil) = super::backdrop_layers(Some(true));
        let art = |light: f32| (180.0 * light).round() as u8;
        assert_eq!(tint, Some([art(veiled), art(shaded)]));
        assert_eq!(tint, Some([95, 60]));
        assert_eq!(veil, None, "art that fills its picture needs no black");
        assert_eq!(super::backdrop_layers(None), (None, Some([120, 170])));
    }

    /// A cover with see-through parts shows the window through them, and
    /// only black over the whole view darkens that. So it is the art at 180
    /// under the two blacks as one, which leaves the art as dark as before.
    #[test]
    fn a_see_through_cover_keeps_the_black_over_it() {
        let (tint, veil) = super::backdrop_layers(Some(false));
        assert_eq!(tint, Some([180, 180]));
        assert_eq!(veil, Some([120, 170]));
        let under = |veil: u8| (180.0 * (1.0 - f32::from(veil) / 255.0)).round() as u8;
        let (whole, _) = super::backdrop_layers(Some(true));
        assert_eq!(whole, Some([under(120), under(170)]));
    }

    #[test]
    fn fullscreen_backdrop_prefers_small_art_with_large_art_as_fallback() {
        let small = "small".to_string();
        let large = "large".to_string();
        assert_eq!(
            preferred_backdrop_art(Some(small.clone()), Some(large.clone())),
            Some(small)
        );
        assert_eq!(
            preferred_backdrop_art(None, Some(large.clone())),
            Some(large)
        );
        assert_eq!(preferred_backdrop_art(None, None), None);
    }

    #[test]
    fn fullscreen_content_width_never_inverts_a_narrow_viewport() {
        for viewport_width in [0.0, 24.0, 47.0, 48.0, 64.0, 760.0, 2_000.0] {
            let width = fullscreen_content_width(viewport_width);
            assert!(width >= 0.0);
            assert!(width <= (viewport_width - 48.0).max(0.0));
        }
        assert_eq!(fullscreen_content_width(47.0), 0.0);
        assert_eq!(fullscreen_content_width(2_000.0), 960.0);
    }

    /// A white picture ends up as dark as the dimmed art, and full white
    /// words on it above WCAG's 7:1.
    #[test]
    fn white_is_dimmed_until_the_words_read_on_it() {
        let dim = super::backdrop_dim(1.0);
        let linear = |value: f32| ((value + 0.055) / 1.055).powf(2.4);
        let contrast = 1.05 / (linear(dim) + 0.05);
        assert!(contrast >= 7.0, "{contrast}");
    }

    #[test]
    fn a_dark_picture_is_dimmed_less_but_never_left_alone() {
        assert!(super::backdrop_dim(0.1) > super::backdrop_dim(1.0));
        assert!(super::backdrop_dim(0.0) <= 0.32);
    }

    #[test]
    fn unsynced_scroll_center_clamps_to_the_reachable_scroll_range() {
        let top = 12.0;
        let height = 2000.0;
        let viewport = 600.0;
        let max_offset = height + super::UNSYNCED_END_ROOM - viewport;

        // Start of track clamps to offset 0 (centre of first viewport).
        assert_eq!(
            super::unsynced_scroll_center(top, height, viewport, 0, 200_000),
            Some(top + viewport * 0.5)
        );
        // Middle of track centres the estimated reading point.
        assert_eq!(
            super::unsynced_scroll_center(top, height, viewport, 100_000, 200_000),
            Some(top + height * 0.5)
        );
        // End of track clamps to max_offset instead of overshooting past it.
        assert_eq!(
            super::unsynced_scroll_center(top, height, viewport, 200_000, 200_000),
            Some(top + max_offset + viewport * 0.5)
        );
        // Short lyrics that already fit in the viewport need no scroll.
        assert_eq!(
            super::unsynced_scroll_center(top, 300.0, viewport, 100_000, 200_000),
            None
        );
        // Unknown duration needs no scroll.
        assert_eq!(
            super::unsynced_scroll_center(top, height, viewport, 0, 0),
            None
        );
    }
}
