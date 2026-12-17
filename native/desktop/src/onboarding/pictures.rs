//! Non-interactive pictures on the onboarding board. All offsets are in
//! unscaled card coordinates, measured before the card rotates around its center.
use super::{
    AgentKind, BoardGeom, Theme, icon, paint_rotated_rounded_rect, render_agent_mark,
    render_snow_drift,
};
use gpui::{
    AnyElement, Bounds, BoxShadow, FontWeight, Hsla, Pixels, Transformation, canvas, div, img,
    point, prelude::*, px, radians,
};

#[derive(Clone, Copy)]
struct Card {
    rect: [f32; 4],
    angle: f32,
}

impl Card {
    fn offset(self, x: f32, y: f32) -> (f32, f32) {
        let [_, _, w, h] = self.rect;
        let (sin, cos) = self.angle.to_radians().sin_cos();
        let (dx, dy) = (x - w * 0.5, y - h * 0.5);
        (dx * cos - dy * sin, dx * sin + dy * cos)
    }
}

struct Block {
    rect: [f32; 4],
    radius: f32,
    color: Hsla,
}

struct Picture {
    g: BoardGeom,
    t: Theme,
    card: Card,
    blocks: Vec<Block>,
    foreground: Vec<AnyElement>,
}

impl Picture {
    fn new(g: BoardGeom, t: Theme, rect: [f32; 4], angle: f32, radius: f32) -> Self {
        let mut picture = Self {
            g,
            t,
            card: Card { rect, angle },
            blocks: Vec::new(),
            foreground: Vec::new(),
        };
        picture.fill([0., 0., rect[2], rect[3]], radius, t.c("bg-surface"));
        picture
    }

    fn fill(&mut self, rect: [f32; 4], radius: f32, color: Hsla) {
        self.blocks.push(Block {
            rect,
            radius,
            color,
        });
    }

    fn line(&mut self, x: f32, y: f32, width: f32, strong: bool) {
        let color = if strong {
            self.t.c("shell-row").opacity(0.24)
        } else {
            self.t.c("border-default")
        };
        self.fill([x, y, width, if strong { 11. } else { 8. }], 6., color);
    }

    fn place(&mut self, rect: [f32; 4], child: impl IntoElement) {
        let [x, y, w, h] = rect;
        let [_, _, width, height] = self.card.rect;
        let (dx, dy) = self.card.offset(x + w / 2., y + h / 2.);
        self.foreground.push(
            div()
                .absolute()
                .left(self.g.s((width - w) / 2. + dx))
                .top(self.g.s((height - h) / 2. + dy))
                .w(self.g.s(w))
                .h(self.g.s(h))
                .flex()
                .items_center()
                .justify_center()
                .child(child)
                .into_any_element(),
        );
    }

    fn glyph(&mut self, name: &'static str, x: f32, y: f32, size: f32, ink: &'static str) {
        self.place(
            [x, y, size, size],
            icon(name, size * self.g.scale, self.t.c(ink)).with_transformation(
                Transformation::rotate(radians(self.card.angle.to_radians())),
            ),
        );
    }

    fn agent(&mut self, agent: AgentKind, x: f32, y: f32, size: f32) {
        self.place(
            [x, y, size, size],
            render_agent_mark(agent, size * self.g.scale, self.card.angle, self.t),
        );
    }

    fn fox(&mut self, x: f32, y: f32, size: f32) {
        use std::sync::{Arc, LazyLock};
        static FOX: LazyLock<Arc<gpui::Image>> = LazyLock::new(|| {
            Arc::new(gpui::Image::from_bytes(
                gpui::ImageFormat::Svg,
                include_bytes!(concat!(env!("OUT_DIR"), "/board-fox.svg")).to_vec(),
            ))
        });
        self.place(
            [x, y, size, size],
            img(FOX.clone()).size(self.g.s(size)).flex_none(),
        );
    }

    fn render(self) -> AnyElement {
        let Self {
            g,
            t,
            card,
            blocks,
            foreground,
        } = self;
        let [x, y, w, h] = card.rect;
        div()
            .absolute()
            .left(g.x(x))
            .top(g.y(y))
            .w(g.s(w))
            .h(g.s(h))
            .child(
                div()
                    .absolute()
                    .inset(g.s(4.))
                    .rounded(g.s(20.))
                    .shadow(vec![
                        BoxShadow::new(px(0.), g.s(6.), t.c("onboarding-picture-shadow"))
                            .blur_radius(g.s(12.)),
                    ]),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds: Bounds<Pixels>, _, window, _| {
                        for (index, block) in blocks.iter().enumerate() {
                            let [x, y, w, h] = block.rect;
                            let (dx, dy) = card.offset(x + w / 2., y + h / 2.);
                            paint_rotated_rounded_rect(
                                window,
                                bounds.center() + point(g.s(dx), g.s(dy)),
                                w * g.scale,
                                h * g.scale,
                                block.radius * g.scale,
                                card.angle,
                                block.color,
                                (index == 0).then(|| (0.5 * g.scale, t.c("border-default"))),
                            );
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .children(foreground)
            .into_any_element()
    }
}

pub(super) fn render_browser_stage(g: BoardGeom, t: Theme) -> AnyElement {
    let mut browser = Picture::new(g, t, [160., 299., 400., 359.], -3., 22.);
    browser.fill([0., 0., 400., 44.], 22., t.c("bg-subtle"));
    browser.fill([0., 22., 400., 14.], 0., t.c("bg-subtle"));
    browser.fill([0., 36., 400., 9.], 0., t.c("bg-surface"));
    for left in [14., 29., 44.] {
        browser.fill([left, 13.5, 9., 9.], 4.5, t.c("border-default"));
    }
    browser.fill([166., 8., 84., 20.], 10., t.c("bg-surface"));
    browser.glyph("SquareLock02Icon", 178., 12.5, 11., "shell-faint");
    browser.place(
        [194., 8., 44., 20.],
        div()
            .text_size(g.s(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("shell-faint"))
            .child("kettu.sh"),
    );
    browser.fox(181., 70., 38.);
    browser.line(118., 126., 164., true);
    browser.line(93., 147., 214., false);
    browser.fill([44., 183., 312., 30.], 15., t.c("bg-subtle"));
    browser.line(60., 194., 110., false);
    browser.fill([44., 227., 312., 30.], 15., t.c("send"));
    for (i, name) in ["GithubIcon", "GoogleIcon", "AppleIcon"]
        .into_iter()
        .enumerate()
    {
        let x = 128. + i as f32 * 52.;
        browser.fill([x, 281., 40., 40.], 20., t.c("bg-subtle"));
        browser.glyph(name, x + 12., 293., 16., "shell-row");
    }
    div()
        .absolute()
        .inset_0()
        .child(render_snow_drift(g, t.dark))
        .child(browser.render())
        .into_any_element()
}

pub(super) fn render_agents_stage(g: BoardGeom, agents: &[AgentKind], t: Theme) -> AnyElement {
    let shown = &agents[..agents.len().min(4)];
    let mut session = Picture::new(g, t, [120., 262., 480., 202.], -2., 22.);
    session.fox(130., 30., 28.);
    session.line(170., 38.5, 180., true);
    session.fill([26., 84., 428., 92.], 18., t.c("bg-subtle"));
    session.line(44., 102., 230., false);
    session.glyph("Folder01Icon", 53., 143.5, 13., "shell-faint");
    session.line(73., 146., 40., false);
    if let Some(&first) = shown.first() {
        session.fill([128., 137., 92., 26.], 13., t.c("bg-surface"));
        session.agent(first, 137., 142.5, 15.);
        session.line(159., 146., 52., false);
    }
    session.fill([412., 136., 28., 28.], 14., t.c("send"));
    session.glyph("ArrowUp02Icon", 419.5, 143.5, 13., "on-fill");
    div()
        .absolute()
        .inset_0()
        .child(render_snow_drift(g, t.dark))
        .child(session.render())
        .when(!shown.is_empty(), |stage| {
            let mut menu = Picture::new(
                g,
                t,
                [244., 440., 250., 14. + shown.len() as f32 * 40.],
                3.,
                18.,
            );
            menu.fill([8., 8., 234., 38.], 11., t.c("onboarding-fox-tint"));
            menu.glyph("Tick02Icon", 217., 20., 14., "onboarding-fox-ink");
            for (i, &agent) in shown.iter().enumerate() {
                let y = 27. + i as f32 * 40.;
                menu.agent(agent, 19., y - 9., 18.);
                menu.line(
                    48.,
                    y - if i == 0 { 5.5 } else { 4. },
                    [96., 74., 86., 64.][i],
                    i == 0,
                );
            }
            stage.child(menu.render())
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_preserves_the_board_center_and_card_width() {
        let card = Card {
            rect: [160., 299., 400., 359.],
            angle: -3.,
        };
        assert_eq!(card.offset(200., 179.5), (0., 0.));
        let (x, y) = card.offset(400., 179.5);
        assert!(y < 0.);
        assert!((x.hypot(y) - 200.).abs() < 0.001);
    }
}
