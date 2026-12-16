//! What critics and listeners made of an album, under its header: its
//! scores, a line of single critics' scores, and its pages on Album of the
//! Year and Rate Your Music.

use egui::{Color32, Sense, vec2};

use crate::api::models::Album;
use crate::app::App;
use crate::i18n::{gettext, ngettext};
use crate::model::Action;
use crate::ratings::AlbumRatings;
use crate::theme::{self, Icon, Palette};
use crate::util;

/// The height of a score, the height of the buttons beside it.
const CHIP_HEIGHT: f32 = 30.0;

/// Metacritic's score colours: green from 75, yellow from 50, red below.
const FAVOURABLE: Color32 = Color32::from_rgb(0x4c, 0xb8, 0x4f);
const MIXED: Color32 = Color32::from_rgb(0xf2, 0xc1, 0x2e);
const UNFAVOURABLE: Color32 = Color32::from_rgb(0xe5, 0x48, 0x4d);

/// Album of the Year and Rate Your Music, by name and site.
const SITES: [Site; 2] = [Site::AlbumOfTheYear, Site::RateYourMusic];

#[derive(Clone, Copy)]
enum Site {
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
/// its page first shows.
pub fn row(app: &mut App, ui: &mut egui::Ui, album: &Album) {
    app.actions
        .push(Action::RequestAlbumRatings(album.uri.clone()));
    let palette = app.palette;
    let locale = app.locale;
    let ratings = app.album_ratings(&album.uri).cloned();
    let artist = album
        .artists
        .first()
        .map_or("", |artist| artist.name.as_str());
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        if let Some(ratings) = &ratings {
            if let Some(score) = ratings.metacritic {
                chip(
                    ui,
                    &palette,
                    &score.to_string(),
                    "Metacritic",
                    Some(metacritic_colour(score)),
                )
                .on_hover_text(
                    gettext(
                        locale,
                        "Metacritic's weighted average of critics' reviews, out of 100",
                    )
                    .as_ref(),
                );
            }
            for aggregate in &ratings.aggregates {
                chip(ui, &palette, &aggregate.score, &aggregate.source, None)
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
                chip(
                    ui,
                    &palette,
                    &format!("★ {:.1}", listeners.average),
                    &format!("MusicBrainz · {votes}"),
                    None,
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
            if theme::soft_button(ui, &palette, Some(Icon::ExternalLink), site.name(), false)
                .on_hover_text(hover)
                .clicked()
            {
                app.actions.push(Action::OpenUrl(site.link(
                    ratings.as_ref(),
                    artist,
                    &album.name,
                )));
            }
        }
    });
    if let Some(ratings) = &ratings
        && !ratings.reviews.is_empty()
    {
        critics_line(app, ui, ratings);
    }
}

/// The single critics' scores on one line, all of them on hover; a click
/// opens the article they come from.
fn critics_line(app: &mut App, ui: &mut egui::Ui, ratings: &AlbumRatings) {
    let palette = app.palette;
    let locale = app.locale;
    let scores: Vec<String> = ratings
        .reviews
        .iter()
        .map(|review| format!("{} {}", review.source, review.score))
        .collect();
    let mut text = egui::text::LayoutJob::default();
    text.append(
        &format!("{}  ", gettext(locale, "Critics")),
        0.0,
        egui::TextFormat::simple(theme::semibold(12.5), palette.secondary),
    );
    text.append(
        &scores.join("  ·  "),
        0.0,
        egui::TextFormat::simple(theme::regular(12.5), palette.secondary),
    );
    text.wrap = egui::text::TextWrapping::truncate_at_width(ui.available_width());
    ui.add_space(6.0);
    let hover = format!(
        "{}\n\n{}",
        scores.join("\n"),
        gettext(
            locale,
            "From the album's Wikipedia article. Click to read the reviews there."
        )
    );
    let response = ui
        .add(egui::Label::new(text).sense(Sense::click()))
        .on_hover_text(hover);
    if let Some(article) = &ratings.article {
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if response.clicked() {
            app.actions.push(Action::OpenUrl(article.clone()));
        }
    }
}

/// A score with its source beside it, the score on `fill` when given.
fn chip(
    ui: &mut egui::Ui,
    palette: &Palette,
    score: &str,
    source: &str,
    fill: Option<Color32>,
) -> egui::Response {
    let score_text = if fill.is_some() {
        Color32::from_rgb(0x10, 0x10, 0x10)
    } else {
        palette.text
    };
    let score = ui
        .painter()
        .layout_no_wrap(score.to_string(), theme::bold(13.0), score_text);
    let source =
        ui.painter()
            .layout_no_wrap(source.to_string(), theme::regular(12.5), palette.secondary);
    let pad = 10.0;
    let gap = 7.0;
    let score_box = vec2(score.size().x + 10.0, 22.0);
    let width = pad + score_box.x + gap + source.size().x + pad + 2.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, CHIP_HEIGHT), Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, CHIP_HEIGHT / 2.0, palette.surface);
        let score_rect = egui::Rect::from_min_size(
            egui::pos2(rect.left() + pad - 4.0, rect.center().y - score_box.y / 2.0),
            score_box,
        );
        if let Some(fill) = fill {
            painter.rect_filled(score_rect, 5.0, fill);
        }
        painter.galley(score_rect.center() - score.size() / 2.0, score, score_text);
        painter.galley(
            egui::pos2(
                score_rect.right() + gap,
                rect.center().y - source.size().y / 2.0,
            ),
            source,
            palette.secondary,
        );
    }
    response
}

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
}
