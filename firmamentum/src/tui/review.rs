//  imports
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::theme::{ self, bold, fg };
use super::widgets::text;
use super::App;
use crate::state::State;

//  what the models know about one stock, asked for with /
pub fn draw(buf: &mut Buffer, area: Rect, st: &State, app: &App) {
    let Some(review) = &st.review else {
        let hint = "PRESS / AND TYPE THE SYMBOL OF ONE OF THE STOCKS THE MODEL RANKS TODAY";
        return text(buf, area, 0, 0, hint, fg(theme::DIM));
    };

    text(buf, area, 0, 0, &review.sym, bold(theme::TEXT));
    if !review.error.is_empty() {
        return text(buf, area, 0, 2, &review.error, fg(theme::TEXT));
    }

    if !review.ready {
        let light = theme::blend(theme::FAINT, theme::ACCENT, 0.4 + 0.6 * app.pulse());
        text(buf, area, 0, 2, "●", fg(light));
        return text(buf, area, 2, 2, "ASKING THE MODEL", fg(theme::TEXT));
    }
}
