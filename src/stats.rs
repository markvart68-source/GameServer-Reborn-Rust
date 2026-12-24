//! Statistiky dashboardu – jednoduché SVG sloupcové grafy
//! generované na serveru (bez JS knihoven).
//!
//! Data dodává [`crate::db::Database::daily_stats`]: aktivní
//! hráči z `PlayerLogins` a nové účty z `UserData.CreatedAt`.

use crate::db::DailyStat;
use crate::routes::common::iso8601_utc;

/// Datum dne (UTC) jako `2026-12-24`.
pub fn day_label(day_start: i64) -> String {
    iso8601_utc(day_start)[..10].to_owned()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Sloupcový SVG graf denních hodnot. `values` vybírá z každého
/// dne hodnotu (aktivní hráči / nové účty), `color` je barva
/// sloupců, `unit` popisek do tooltipu sloupce. Graf je
/// responzivní (`viewBox`, šířka 100 %) a texty mají barvu
/// dashboardu (tmavé téma).
pub fn bar_chart_svg(
    series: &[DailyStat],
    values: impl Fn(&DailyStat) -> i64,
    color: &str,
    unit: &str,
) -> String {
    const WIDTH: f64 = 720.0;
    const HEIGHT: f64 = 240.0;
    const LEFT: f64 = 40.0;
    const RIGHT: f64 = 712.0;
    const TOP: f64 = 28.0;
    const BOTTOM: f64 = 196.0;
    let max = series.iter().map(&values).max().unwrap_or(0).max(1);
    let slot = if series.is_empty() {
        0.0
    } else {
        (RIGHT - LEFT) / series.len() as f64
    };
    let bar_width = (slot * 0.7).max(1.0);
    let mut svg = format!(
        "<svg viewBox=\"0 0 {WIDTH} {HEIGHT}\" width=\"100%\" role=\"img\" \
         xmlns=\"http://www.w3.org/2000/svg\" style=\"max-width:720px\">"
    );
    // Měřítko: maximum vlevo nahoře a základní osa.
    svg.push_str(&format!(
        "<text x=\"{LEFT}\" y=\"16\" fill=\"#f6f6f6\" font-size=\"11\">max {max}</text>\
         <line x1=\"{LEFT}\" y1=\"{BOTTOM}\" x2=\"{RIGHT}\" y2=\"{BOTTOM}\" \
         stroke=\"#666\" stroke-width=\"1\"/>"
    ));
    if series.iter().all(|day| values(day) == 0) {
        svg.push_str(
            "<text x=\"376\" y=\"112\" fill=\"#f6f6f6\" font-size=\"13\" \
             text-anchor=\"middle\">Žádná data v tomto období</text>",
        );
    }
    for (index, day) in series.iter().enumerate() {
        let value = values(day);
        let height = (value as f64 / max as f64) * (BOTTOM - TOP);
        let x = LEFT + index as f64 * slot + (slot - bar_width) / 2.0;
        let y = BOTTOM - height;
        let label = day_label(day.day_start);
        svg.push_str(&format!(
            "<rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{bar_width:.1}\" \
             height=\"{height:.1}\" fill=\"{color}\">\
             <title>{}: {value} {}</title></rect>",
            escape(&label),
            escape(unit)
        ));
        if value > 0 {
            svg.push_str(&format!(
                "<text x=\"{:.1}\" y=\"{:.1}\" fill=\"#f6f6f6\" font-size=\"10\" \
                 text-anchor=\"middle\">{value}</text>",
                x + bar_width / 2.0,
                y - 4.0
            ));
        }
        // Datum pod osou (MM-DD), pootočené, aby se vešlo i 30 dní.
        svg.push_str(&format!(
            "<text x=\"{:.1}\" y=\"{:.1}\" fill=\"#f6f6f6\" font-size=\"9\" \
             text-anchor=\"end\" transform=\"rotate(-45 {:.1} {:.1})\">{}</text>",
            x + bar_width / 2.0,
            BOTTOM + 12.0,
            x + bar_width / 2.0,
            BOTTOM + 12.0,
            escape(&label[5..])
        ));
    }
    svg.push_str("</svg>");
    svg
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(values: &[i64]) -> Vec<DailyStat> {
        values
            .iter()
            .enumerate()
            .map(|(i, value)| DailyStat {
                day_start: 1_699_920_000 + i as i64 * 86_400,
                active_players: *value,
                new_accounts: 0,
            })
            .collect()
    }

    #[test]
    fn bar_chart_svg_renders_bars_labels_and_empty_state() {
        let svg = bar_chart_svg(
            &series(&[0, 2, 5]),
            |d| d.active_players,
            "#0098ED",
            "hráčů",
        );
        assert!(svg.starts_with("<svg"), "{svg}");
        assert!(svg.contains("max 5"), "{svg}");
        assert_eq!(svg.matches("<rect").count(), 3);
        assert!(svg.contains("<title>2023-11-16: 5 hráčů</title>"), "{svg}");
        assert!(svg.contains(">11-14</text>"), "{svg}");
        assert!(!svg.contains("Žádná data"), "{svg}");

        let empty = bar_chart_svg(&series(&[0, 0]), |d| d.new_accounts, "#2ecc71", "účtů");
        assert!(empty.contains("Žádná data v tomto období"), "{empty}");
        assert!(empty.contains("max 1"), "{empty}");
        assert_eq!(day_label(1_699_920_000), "2023-11-14");
    }
}
