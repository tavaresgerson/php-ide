//! An execution plan in a result tab (16.4): a tree with cost, rows and
//! time per node, or a diagram of boxes; the nodes that take the most
//! (time when analyzed, estimated cost otherwise) are highlighted.

use eframe::egui;
use phpide_db::plan::{Plan, PlanNode};
use phpide_icons::IconId;

use crate::design::components::IconButton;
use crate::design::tokens::{space, typography};

const BOX_WIDTH: f32 = 236.0;
const BOX_HEIGHT: f32 = 66.0;
const GAP_X: f32 = 22.0;
const GAP_Y: f32 = 34.0;
const MARGIN: f32 = 16.0;

/// `12`, `3.5`, `0.27`, `1,204`.
pub(crate) fn amount(value: f64) -> String {
    if value >= 1000.0 {
        let whole = format!("{:.0}", value);
        let mut out = String::new();
        for (index, digit) in whole.chars().enumerate() {
            if index > 0 && (whole.len() - index) % 3 == 0 {
                out.push(',');
            }
            out.push(digit);
        }
        out
    } else if value >= 100.0 || value.fract() == 0.0 {
        format!("{value:.0}")
    } else if value >= 10.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.2}")
    }
}

fn time(ms: f64) -> String {
    if ms >= 1000.0 {
        format!("{:.2} s", ms / 1000.0)
    } else {
        format!("{} ms", amount(ms))
    }
}

/// `490 rows` or `490 of 167 est.` when analyzed.
fn rows_label(node: &PlanNode) -> String {
    match (node.actual_rows, node.rows) {
        (Some(actual), Some(estimate)) if (actual - estimate).abs() >= 0.5 => {
            format!("{} rows (est. {})", amount(actual), amount(estimate))
        }
        (Some(actual), _) => format!("{} rows", amount(actual)),
        (None, Some(estimate)) => format!("{} rows est.", amount(estimate)),
        (None, None) => String::new(),
    }
}

/// The summary above the plan.
fn summary(plan: &Plan) -> String {
    let mut parts = Vec::new();
    if let Some(cost) = plan.root.cost {
        parts.push(format!("Estimated cost {}", amount(cost)));
    }
    if let Some(ms) = plan.planning_ms {
        parts.push(format!("planning {}", time(ms)));
    }
    if let Some(ms) = plan.execution_ms.or(plan.root.time_ms) {
        parts.push(format!("execution {}", time(ms)));
    }
    let nodes = plan.root.walk().len();
    parts.push(format!("{nodes} node{}", if nodes == 1 { "" } else { "s" }));
    if plan.analyzed {
        parts.push("analyzed, rolled back".into());
    }
    parts.join(" · ")
}

/// The color of a hot node by its rank (heaviest first).
fn heat(p: &crate::design::tokens::Palette, rank: Option<usize>) -> Option<egui::Color32> {
    match rank {
        Some(0) => Some(p.error),
        Some(_) => Some(p.warning),
        None => None,
    }
}

/// Shows `plan`; `diagram` switches between the two views.
pub(crate) fn show_plan(ui: &mut egui::Ui, id: u64, plan: &Plan, diagram: &mut bool) {
    let theme = crate::design::current(ui.ctx());
    let p = theme.palette;
    let hot = plan.hot_spots(3);
    let shares = plan.shares();
    let rank_of = |index: usize| hot.iter().position(|h| *h == index);
    ui.add_space(space::S2);
    ui.horizontal(|ui| {
        ui.add_space(space::S4);
        ui.label(
            egui::RichText::new(summary(plan))
                .size(typography::SMALL)
                .color(p.text_secondary),
        );
        if let Some(note) = &plan.note {
            ui.label(
                egui::RichText::new(note)
                    .size(typography::SMALL)
                    .color(p.warning),
            );
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(space::S3);
            if IconButton::new(IconId::Hierarchy, "Diagram")
                .selected(*diagram)
                .show(ui)
                .clicked()
            {
                *diagram = true;
            }
            if IconButton::new(IconId::ListBullet, "Tree")
                .selected(!*diagram)
                .show(ui)
                .clicked()
            {
                *diagram = false;
            }
        });
    });
    ui.add_space(space::S2);
    if *diagram {
        diagram_view(ui, id, plan, &shares, &rank_of);
    } else {
        tree_view(ui, id, plan, &shares, &rank_of);
    }
}

const COLUMNS: [(&str, f32); 4] = [
    ("Cost", 70.0),
    ("Rows", 170.0),
    ("Time", 80.0),
    ("Share", 110.0),
];
const GAP: f32 = 12.0;

fn operation_width(ui: &egui::Ui) -> f32 {
    let fixed: f32 = COLUMNS.iter().map(|(_, w)| w).sum::<f32>() + GAP * COLUMNS.len() as f32;
    (ui.available_width() - fixed - space::S4 * 2.0).max(240.0)
}

/// A right-aligned cell.
fn number_cell(ui: &mut egui::Ui, width: f32, text: egui::RichText) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, 18.0),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            ui.set_width(width);
            ui.label(text);
        },
    );
}

fn tree_view(
    ui: &mut egui::Ui,
    id: u64,
    plan: &Plan,
    shares: &[f64],
    rank_of: &dyn Fn(usize) -> Option<usize>,
) {
    let theme = crate::design::current(ui.ctx());
    let p = theme.palette;
    let nodes = plan.root.walk();
    egui::ScrollArea::both()
        .id_salt(("plan-tree", id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let width = operation_width(ui);
            let muted = |text: &str| {
                egui::RichText::new(text)
                    .size(typography::SMALL)
                    .color(p.text_muted)
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                ui.add_space(space::S2);
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 18.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_width(width);
                        ui.label(muted("Operation"));
                    },
                );
                for (label, w) in COLUMNS {
                    number_cell(ui, w, muted(label));
                }
            });
            for (index, (depth, node)) in nodes.iter().enumerate() {
                let rank = rank_of(index);
                let color = heat(&p, rank);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.x = GAP;
                    ui.add_space(space::S2);
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 18.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(width);
                            ui.spacing_mut().item_spacing.y = space::S1;
                            let indent = *depth as f32 * 16.0;
                            let marker = if *depth == 0 { "" } else { "└ " };
                            let mut text =
                                egui::RichText::new(format!("{marker}{}", node.operation))
                                    .color(p.text_primary);
                            if rank.is_some() {
                                text = text.strong();
                            }
                            let line =
                                |ui: &mut egui::Ui, at: f32, text: egui::RichText, height: f32| {
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(width, height),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = 0.0;
                                            ui.add_space(at);
                                            ui.add(egui::Label::new(text).truncate());
                                        },
                                    );
                                };
                            line(ui, indent, text, 18.0);
                            for (key, value) in &node.details {
                                line(ui, indent + 14.0, muted(&format!("{key}: {value}")), 14.0);
                            }
                        },
                    );
                    let value = |text: String| egui::RichText::new(text).color(p.text_secondary);
                    number_cell(
                        ui,
                        COLUMNS[0].1,
                        value(node.cost.map(amount).unwrap_or_default()),
                    );
                    number_cell(ui, COLUMNS[1].1, value(rows_label(node)));
                    number_cell(
                        ui,
                        COLUMNS[2].1,
                        value(node.time_ms.map(time).unwrap_or_default()),
                    );
                    let share = shares.get(index).copied().unwrap_or(0.0);
                    let (bar, _) = ui
                        .allocate_exact_size(egui::vec2(COLUMNS[3].1, 18.0), egui::Sense::hover());
                    let track = egui::Rect::from_min_size(
                        bar.left_center() + egui::vec2(8.0, -3.0),
                        egui::vec2(COLUMNS[3].1 - 50.0, 6.0),
                    );
                    ui.painter().rect_filled(track, 3.0, p.bg_inset);
                    ui.painter().rect_filled(
                        egui::Rect::from_min_size(
                            track.min,
                            egui::vec2(track.width() * share as f32, 6.0),
                        ),
                        3.0,
                        color.unwrap_or(p.accent),
                    );
                    ui.painter().text(
                        bar.right_center(),
                        egui::Align2::RIGHT_CENTER,
                        format!("{:.0}%", share * 100.0),
                        egui::FontId::proportional(typography::SMALL),
                        p.text_secondary,
                    );
                });
                ui.add_space(space::S2);
            }
        });
}

/// Centers of the boxes (walk order) and the width used.
fn place(node: &PlanNode, depth: usize, next_x: &mut f32, out: &mut Vec<(f32, usize)>) -> f32 {
    let index = out.len();
    out.push((0.0, depth));
    let center = if node.children.is_empty() {
        let center = *next_x + BOX_WIDTH / 2.0;
        *next_x += BOX_WIDTH + GAP_X;
        center
    } else {
        let centers: Vec<f32> = node
            .children
            .iter()
            .map(|child| place(child, depth + 1, next_x, out))
            .collect();
        (centers[0] + centers[centers.len() - 1]) / 2.0
    };
    out[index].0 = center;
    center
}

fn elide(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        text.chars().take(max - 1).collect::<String>() + "…"
    }
}

fn diagram_view(
    ui: &mut egui::Ui,
    id: u64,
    plan: &Plan,
    shares: &[f64],
    rank_of: &dyn Fn(usize) -> Option<usize>,
) {
    let theme = crate::design::current(ui.ctx());
    let p = theme.palette;
    let nodes = plan.root.walk();
    let mut centers = Vec::new();
    let mut next_x = 0.0;
    place(&plan.root, 0, &mut next_x, &mut centers);
    let depth = nodes.iter().map(|(d, _)| *d).max().unwrap_or(0);
    let size = egui::vec2(
        (next_x - GAP_X).max(BOX_WIDTH) + MARGIN * 2.0,
        (depth + 1) as f32 * (BOX_HEIGHT + GAP_Y) - GAP_Y + MARGIN * 2.0,
    );
    egui::ScrollArea::both()
        .id_salt(("plan-diagram", id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let (area, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            let painter = ui.painter_at(area.expand(2.0));
            let origin = area.min + egui::vec2(MARGIN, MARGIN);
            let rect_of = |index: usize| {
                let (x, depth) = centers[index];
                egui::Rect::from_min_size(
                    origin + egui::vec2(x - BOX_WIDTH / 2.0, depth as f32 * (BOX_HEIGHT + GAP_Y)),
                    egui::vec2(BOX_WIDTH, BOX_HEIGHT),
                )
            };
            // Edges: each node to its parent (the last shallower one).
            for index in 1..nodes.len() {
                let depth = nodes[index].0;
                if let Some(parent) = (0..index).rev().find(|i| nodes[*i].0 + 1 == depth) {
                    let from = rect_of(parent).center_bottom();
                    let to = rect_of(index).center_top();
                    let middle = (from.y + to.y) / 2.0;
                    let stroke = egui::Stroke::new(1.0, p.border_strong);
                    painter.line_segment([from, egui::pos2(from.x, middle)], stroke);
                    painter.line_segment(
                        [egui::pos2(from.x, middle), egui::pos2(to.x, middle)],
                        stroke,
                    );
                    painter.line_segment([egui::pos2(to.x, middle), to], stroke);
                }
            }
            for (index, (_, node)) in nodes.iter().enumerate() {
                let rect = rect_of(index);
                let rank = rank_of(index);
                let color = heat(&p, rank);
                painter.rect_filled(rect, 6.0, p.bg_elevated);
                painter.rect_stroke(
                    rect,
                    6.0,
                    egui::Stroke::new(
                        if rank.is_some() { 2.0 } else { 1.0 },
                        color.unwrap_or(p.border_subtle),
                    ),
                    egui::StrokeKind::Inside,
                );
                painter.text(
                    rect.left_top() + egui::vec2(10.0, 9.0),
                    egui::Align2::LEFT_TOP,
                    elide(&node.operation, 30),
                    egui::FontId::proportional(typography::BODY),
                    p.text_primary,
                );
                let metrics = [
                    node.time_ms.map(time),
                    node.cost.map(|c| format!("cost {}", amount(c))),
                    Some(rows_label(node)).filter(|r| !r.is_empty()),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
                painter.text(
                    rect.left_top() + egui::vec2(10.0, 30.0),
                    egui::Align2::LEFT_TOP,
                    elide(&metrics, 38),
                    egui::FontId::proportional(typography::SMALL),
                    p.text_secondary,
                );
                let share = shares.get(index).copied().unwrap_or(0.0);
                let track = egui::Rect::from_min_size(
                    rect.left_bottom() + egui::vec2(10.0, -12.0),
                    egui::vec2(BOX_WIDTH - 60.0, 4.0),
                );
                painter.rect_filled(track, 2.0, p.bg_inset);
                painter.rect_filled(
                    egui::Rect::from_min_size(
                        track.min,
                        egui::vec2(track.width() * share as f32, 4.0),
                    ),
                    2.0,
                    color.unwrap_or(p.accent),
                );
                painter.text(
                    track.right_center() + egui::vec2(8.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    format!("{:.0}%", share * 100.0),
                    egui::FontId::proportional(typography::SMALL),
                    p.text_secondary,
                );
                let response = ui.interact(
                    rect,
                    ui.id().with(("plan-node", id, index)),
                    egui::Sense::hover(),
                );
                if !node.details.is_empty() || node.operation.chars().count() > 30 {
                    response.on_hover_ui(|ui| {
                        ui.label(egui::RichText::new(&node.operation).strong());
                        for (key, value) in &node.details {
                            ui.label(format!("{key}: {value}"));
                        }
                    });
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_well() {
        assert_eq!(amount(12.0), "12");
        assert_eq!(amount(3.456), "3.46");
        assert_eq!(amount(17.38), "17.4");
        assert_eq!(amount(1204.0), "1,204");
        assert_eq!(amount(1_234_567.8), "1,234,568");
        assert_eq!(time(0.287), "0.29 ms");
        assert_eq!(time(2400.0), "2.40 s");
        let node = PlanNode {
            rows: Some(167.0),
            actual_rows: Some(490.0),
            ..PlanNode::default()
        };
        assert_eq!(rows_label(&node), "490 rows (est. 167)");
    }
}
