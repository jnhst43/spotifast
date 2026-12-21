//! What critics and listeners made of an album, under its header: a tile for
//! each average, the logos of Album of the Year and Rate Your Music, which
//! open its pages there, and a line of single critics' scores.

use egui::{Color32, Sense, vec2};

use crate::api::models::Album;
use crate::app::App;
use crate::i18n::{Locale, gettext, ngettext};
use crate::model::Action;
use crate::ratings::{AlbumRatings, Review, Wanted};
use crate::theme::{self, Logo, Palette};
use crate::util;

/// The height of a tile, and of the coloured mark in it.
const HEIGHT: f32 = 44.0;
const MARK: f32 = 34.0;
/// How wide a rating site's logo is.
const LOGO: f32 = 34.0;
/// The room between two critics' scores.
const REVIEW_GAP: f32 = 18.0;
/// A score's text, on its colour.
const INK: Color32 = Color32::from_rgb(0x10, 0x10, 0x10);

/// Metacritic's score colours: green from 75, yellow from 50, red below.
const FAVOURABLE: Color32 = Color32::from_rgb(0x4c, 0xb8, 0x4f);
const MIXED: Color32 = Color32::from_rgb(0xf2, 0xc1, 0x2e);
const UNFAVOURABLE: Color32 = Color32::from_rgb(0xe5, 0x48, 0x4d);

/// Album of the Year and Rate Your Music, by name and site.
const SITES: [Site; 2] = [Site::AlbumOfTheYear, Site::RateYourMusic];

#[derive(Clone, Copy)]
pub enum Site {
    AlbumOfTheYear,
    RateYourMusic,
}

impl Site {
    fn name(self) -> &'static str {
        match self {
            Self::AlbumOfTheYear => "Album of the Year",
            Self::RateYourMusic => "Rate Your Music",
        }
    }

    fn logo(self) -> Logo {
        match self {
            Self::AlbumOfTheYear => Logo::AlbumOfTheYear,
            Self::RateYourMusic => Logo::RateYourMusic,
        }
    }

    /// The ID of its button.
    pub fn id(self) -> egui::Id {
        egui::Id::unique(("album rating site", self.name()))
    }

    /// The album's page there, or its search for the album.
    fn link(self, ratings: Option<&AlbumRatings>, artist: &str, title: &str) -> String {
        match self {
            Self::AlbumOfTheYear => crate::ratings::aoty_link(ratings, artist, title),
            Self::RateYourMusic => crate::ratings::rym_link(ratings, artist, title),
        }
    }

    /// Whether the album's own page there is known.
    fn known(self, ratings: Option<&AlbumRatings>) -> bool {
        ratings.is_some_and(|ratings| match self {
            Self::AlbumOfTheYear => ratings.aoty.is_some(),
            Self::RateYourMusic => ratings.rym.is_some(),
        })
    }
}

/// The ratings row of the album page. The album is looked up once, when
/// its page first shows, and every score shows as soon as it is in.
pub fn row(app: &mut App, ui: &mut egui::Ui, album: &Album) {
    let artist = album
        .artists
        .first()
        .map_or("", |artist| artist.name.as_str());
    if app.album_ratings_due(&album.uri) {
        app.actions
            .push(Action::RequestAlbumRatings(Box::new(Wanted {
                uri: album.uri.clone(),
                title: album.name.clone(),
                artist: artist.to_owned(),
                single: album.album_type.as_deref() == Some("single"),
            })));
    }
    let palette = app.palette;
    let locale = app.locale;
    let ratings = app.album_ratings(&album.uri).cloned();
    let coming = app.album_ratings_coming(&album.uri);
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
        match &ratings {
            Some(ratings) if ratings.has_scores() => scores(app, ui, ratings),
            _ if coming => {
                tile_to_come(ui, &palette);
                tile_to_come(ui, &palette);
            }
            _ => {}
        }
        for site in SITES {
            let hover = if site.known(ratings.as_ref()) {
                // Translators: {site} is a music rating website, such as
                // Album of the Year.
                gettext(locale, "Open this album on {site}")
            } else {
                // Translators: {site} is a music rating website, such as
                // Album of the Year.
                gettext(locale, "Search for this album on {site}")
            }
            .replace("{site}", site.name());
            if logo_button(ui, &palette, site, &hover).clicked() {
                app.actions.push(Action::OpenUrl(site.link(
                    ratings.as_ref(),
                    artist,
                    &album.name,
                )));
            }
        }
    });
    if let Some(ratings) = &ratings {
        critics_line(app, ui, ratings);
    }
}

/// A tile for each average and for Pitchfork's review: the critics' first,
/// then the listeners'.
fn scores(app: &mut App, ui: &mut egui::Ui, ratings: &AlbumRatings) {
    let palette = &app.palette.clone();
    let locale = app.locale;
    if let Some(score) = ratings.metacritic {
        tile(
            ui,
            palette,
            &score.to_string(),
            Some(score),
            "Metacritic",
            &gettext(locale, "Critics"),
        )
        .on_hover_text(
            gettext(
                locale,
                "Metacritic's weighted average of critics' reviews, out of 100",
            )
            .as_ref(),
        );
    }
    if let Some(review) = ratings.pitchfork_and_others().0 {
        let (score, share) = read_score(&review.score);
        let tile = tile(
            ui,
            palette,
            score,
            share,
            "Pitchfork",
            &gettext(locale, "Critics"),
        );
        let response = tile.interact(Sense::click()).on_hover_text(format!(
            "Pitchfork {}\n\n{}",
            review.score,
            from_the_article(locale)
        ));
        open_article(app, ui, &response, ratings);
    }
    for aggregate in &ratings.aggregates {
        let (score, share) = read_score(&aggregate.score);
        tile(
            ui,
            palette,
            score,
            share,
            &aggregate.source,
            &gettext(locale, "Critics"),
        )
        .on_hover_text(gettext(locale, "An average of critics' reviews").as_ref());
    }
    if let Some(listeners) = ratings.listeners {
        let votes = ngettext(
            locale,
            // Translators: {count} is how many listeners rated an
            // album on MusicBrainz.
            "{count} rating",
            "{count} ratings",
            listeners.votes,
        )
        .replace("{count}", &util::format_count(u64::from(listeners.votes)));
        tile(
            ui,
            palette,
            &format!("{:.1}", listeners.average),
            Some((listeners.average * 20.0).round() as u8),
            "MusicBrainz",
            &votes,
        )
        .on_hover_text(
            gettext(
                locale,
                "The average of MusicBrainz listeners' ratings, out of 5",
            )
            .as_ref(),
        );
    }
}

/// A score such as `8.1/10`: the number to show, and how much of the most it
/// is, out of 100.
fn read_score(score: &str) -> (&str, Option<u8>) {
    let (given, most) = score.split_once('/').unwrap_or((score, "100"));
    let given = given.trim();
    let share = given
        .parse::<f32>()
        .ok()
        .zip(most.trim().parse::<f32>().ok())
        .filter(|(given, most)| *given >= 0.0 && *most > 0.0 && given <= most)
        .map(|(given, most)| (given / most * 100.0).round() as u8);
    (given, share)
}

fn from_the_article(locale: Locale) -> std::borrow::Cow<'static, str> {
    gettext(
        locale,
        "From the album's Wikipedia article. Click to read the reviews there.",
    )
}

/// Opens the article the critics' scores come from when `response` was
/// clicked.
fn open_article(app: &mut App, ui: &egui::Ui, response: &egui::Response, ratings: &AlbumRatings) {
    if let Some(article) = &ratings.article {
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if response.clicked() {
            app.actions.push(Action::OpenUrl(article.clone()));
        }
    }
}

/// The other critics' scores on one line: as many as fit whole, and how many
/// more there are. All of them show on hover; a click opens the article they
/// come from.
fn critics_line(app: &mut App, ui: &mut egui::Ui, ratings: &AlbumRatings) {
    let reviews = ratings.pitchfork_and_others().1;
    if reviews.is_empty() {
        return;
    }
    let palette = app.palette;
    let locale = app.locale;
    let quiet = egui::TextFormat::simple(theme::regular(12.5), palette.secondary);
    let strong = egui::TextFormat::simple(theme::semibold(12.5), palette.text);
    let add = |job: &mut egui::text::LayoutJob, review: &Review| {
        let gap = if job.is_empty() { 0.0 } else { REVIEW_GAP };
        job.append(&format!("{} ", review.source), gap, quiet.clone());
        job.append(&review.score, 0.0, strong.clone());
    };
    let more = |job: &mut egui::text::LayoutJob, count: usize| {
        if count > 0 {
            job.append(&format!("+{count}"), REVIEW_GAP, quiet.clone());
        }
    };
    let room = ui.available_width();
    let line = |shown: usize| {
        let mut job = egui::text::LayoutJob::default();
        for review in &reviews[..shown] {
            add(&mut job, review);
        }
        more(&mut job, reviews.len() - shown);
        job.wrap = egui::text::TextWrapping::no_max_width();
        job
    };
    let shown = (1..=reviews.len())
        .rev()
        .find(|&shown| ui.painter().layout_job(line(shown)).size().x <= room)
        .unwrap_or(1);
    let mut job = line(shown);
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    ui.add_space(8.0);
    let scores: Vec<String> = reviews
        .iter()
        .map(|review| format!("{} {}", review.source, review.score))
        .collect();
    let hover = format!("{}\n\n{}", scores.join("\n"), from_the_article(locale));
    let response = ui
        .add(egui::Label::new(job).sense(Sense::click()))
        .on_hover_text(hover);
    open_article(app, ui, &response, ratings);
    ui.add_space(8.0);
}

/// A score on the colour of `share`, how good it is out of 100, with who
/// gave it beside it and `note` below that.
fn tile(
    ui: &mut egui::Ui,
    palette: &Palette,
    score: &str,
    share: Option<u8>,
    name: &str,
    note: &str,
) -> egui::Response {
    let colour = share.map_or(palette.secondary, metacritic_colour);
    let lay = |text: &str, font, colour| ui.painter().layout_no_wrap(text.into(), font, colour);
    let label = format!("{name} {score}");
    let score = lay(score, theme::bold(15.0), INK);
    let name = lay(name, theme::semibold(13.0), palette.text);
    let note = lay(note, theme::regular(11.5), palette.secondary);
    let mark = vec2((score.size().x + 14.0).max(MARK), MARK);
    let inset = (HEIGHT - MARK) / 2.0;
    let width = inset + mark.x + 10.0 + name.size().x.max(note.size().x) + 14.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, HEIGHT), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &label));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, 10.0, palette.surface);
        let mark = egui::Rect::from_min_size(rect.min + egui::Vec2::splat(inset), mark);
        painter.rect_filled(mark, 7.0, colour);
        painter.galley(mark.center() - score.size() / 2.0, score, INK);
        let left = mark.right() + 10.0;
        let top = rect.center().y - (name.size().y + note.size().y) / 2.0;
        let below = top + name.size().y;
        painter.galley(egui::pos2(left, top), name, palette.text);
        painter.galley(egui::pos2(left, below), note, palette.secondary);
    }
    response
}

/// The place of a score still being looked up.
fn tile_to_come(ui: &mut egui::Ui, palette: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(136.0, HEIGHT), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 10.0, palette.surface);
    let inset = (HEIGHT - MARK) / 2.0;
    let mark =
        egui::Rect::from_min_size(rect.min + egui::Vec2::splat(inset), egui::Vec2::splat(MARK));
    painter.rect_filled(mark, 7.0, palette.surface_hover);
    for (y, width) in [(-6.0, 66.0), (7.0, 42.0)] {
        let at = egui::pos2(mark.right() + 10.0, rect.center().y + y);
        painter.rect_filled(
            egui::Rect::from_min_size(at - vec2(0.0, 4.0), vec2(width, 8.0)),
            4.0,
            palette.surface_hover,
        );
    }
}

/// A rating site's logo, which opens the album there.
fn logo_button(ui: &mut egui::Ui, palette: &Palette, site: Site, hover: &str) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(HEIGHT), Sense::hover());
    let response = ui
        .interact(rect, site.id(), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, hover));
    if ui.is_rect_visible(rect) {
        let lit = ui
            .ctx()
            .animate_bool_responsive(response.id, response.hovered() || response.has_focus());
        let size = egui::lerp(LOGO..=LOGO + 4.0, lit);
        let disc = egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(size));
        site.logo().image(Color32::WHITE, size).paint_at(ui, disc);
        let ring = palette
            .secondary
            .gamma_multiply(egui::lerp(0.35..=0.9, lit));
        ui.painter()
            .circle_stroke(disc.center(), size / 2.0, egui::Stroke::new(1.0, ring));
    }
    theme::focus_ring(ui, &response);
    response.on_hover_text(hover)
}

/// The colour Metacritic gives a score: green from 75, yellow from 50, red
/// below.
fn metacritic_colour(score: u8) -> Color32 {
    match score {
        75.. => FAVOURABLE,
        50..75 => MIXED,
        _ => UNFAVOURABLE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metacritic_scores_take_its_colours() {
        assert_eq!(metacritic_colour(96), FAVOURABLE);
        assert_eq!(metacritic_colour(75), FAVOURABLE);
        assert_eq!(metacritic_colour(74), MIXED);
        assert_eq!(metacritic_colour(50), MIXED);
        assert_eq!(metacritic_colour(49), UNFAVOURABLE);
    }

    #[test]
    fn averages_out_of_any_number_are_read() {
        assert_eq!(read_score("8.1/10"), ("8.1", Some(81)));
        assert_eq!(read_score("4 / 5"), ("4", Some(80)));
        assert_eq!(read_score("93"), ("93", Some(93)));
        assert_eq!(read_score("12/10"), ("12", None));
        assert_eq!(read_score("B+"), ("B+", None));
    }
}
