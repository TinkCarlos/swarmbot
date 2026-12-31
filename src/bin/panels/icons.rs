use super::ui;
use iced::widget::canvas::{self, Frame, LineCap, LineJoin, Path, Stroke};
use iced::{color, mouse, Color, Element, Point, Rectangle, Renderer, Size, Theme};

#[derive(Clone, Copy)]
pub enum Icon {
    Brand,
    Plus,
    Send,
    Sidebar,
    Refresh,
    Clock,
    Team,
    File,
    Lead,
    Check,
    Desk,
    Chat,
    Archive,
    Bot,
    Monitor,
    Sliders,
    Network,
    Clip,
    Compare,
}

impl Icon {
    pub fn at<'a, M: 'a>(self, size: u32) -> Element<'a, M> {
        canvas::Canvas::new(self).width(size).height(size).into()
    }
}

impl<M> canvas::Program<M> for Icon {
    type State = ();

    fn draw(
        &self,
        _: &(),
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        frame.scale(bounds.width / 24.0);
        let p = Point::new;
        let rounded =
            |x, y, w, h, r: f32| Path::rounded_rectangle(p(x, y), Size::new(w, h), r.into());
        let stroke = Stroke::default()
            .with_width(1.8)
            .with_line_cap(LineCap::Round)
            .with_line_join(LineJoin::Round)
            .with_color(match self {
                Self::Send => Color::WHITE,
                Self::Lead => color!(0xe59237),
                Self::File => color!(0x408bdd),
                Self::Check => color!(0x239d88),
                _ => ui::secondary(theme),
            });
        let lines = |points: &[(f32, f32)]| {
            Path::new(|path| {
                path.move_to(p(points[0].0, points[0].1));
                for &(x, y) in &points[1..] {
                    path.line_to(p(x, y));
                }
            })
        };
        match self {
            Self::Brand => {
                // Match the speech bubble and three connected nodes of SwarmBot.icns.
                frame.fill(&rounded(0., 0., 24., 24., 5.6), color!(0x5058e5));
                frame.fill(&rounded(3.5, 5.2, 17., 12.9, 4.5), Color::WHITE);
                frame.fill(&lines(&[(6., 15.), (6., 20.5), (12., 17.)]), Color::WHITE);
                frame.stroke(
                    &lines(&[(7., 13.), (12., 9.4), (17., 12.7)]),
                    stroke.with_color(color!(0x5367e8)).with_width(1.25),
                );
                for (x, y, color) in [
                    (7., 13., color!(0x5549ca)),
                    (12., 9.4, color!(0x607ef3)),
                    (17., 12.7, color!(0x00a99e)),
                ] {
                    frame.fill(&Path::circle(p(x, y), 1.85), color);
                    frame.fill(&Path::circle(p(x, y), 0.65), Color::WHITE);
                }
            }
            Self::Sidebar => {
                frame.stroke(&rounded(2., 4., 20., 16., 3.), stroke);
                frame.stroke(&Path::line(p(9., 4.), p(9., 20.)), stroke);
            }
            Self::Send => {
                frame.stroke(&Path::line(p(12., 4.), p(12., 20.)), stroke);
                frame.stroke(&lines(&[(5., 11.), (12., 4.), (19., 11.)]), stroke);
            }
            Self::Refresh => {
                frame.stroke(
                    &Path::new(|path| {
                        path.move_to(p(20., 9.));
                        path.bezier_curve_to(p(16., 0.), p(3., 3.), p(3., 12.));
                        path.bezier_curve_to(p(3., 22.), p(17., 24.), p(20., 15.));
                    }),
                    stroke,
                );
                frame.stroke(&lines(&[(15., 9.), (20., 9.), (20., 4.)]), stroke);
            }
            Self::Clock => {
                frame.stroke(&Path::circle(p(12., 12.), 9.), stroke);
                frame.stroke(&lines(&[(12., 6.), (12., 12.), (16., 14.)]), stroke);
            }
            Self::Team => {
                frame.stroke(&Path::circle(p(9., 7.), 4.), stroke);
                frame.stroke(&rounded(2., 14., 14., 7., 3.), stroke);
                frame.stroke(
                    &Path::new(|path| {
                        path.move_to(p(16., 3.5));
                        path.bezier_curve_to(p(20., 4.), p(20., 10.), p(16., 10.5));
                        path.move_to(p(19., 14.));
                        path.bezier_curve_to(p(22., 15.), p(22., 17.), p(22., 20.));
                    }),
                    stroke,
                );
            }
            Self::File => {
                frame.stroke(
                    &lines(&[
                        (14., 2.),
                        (5., 2.),
                        (5., 22.),
                        (19., 22.),
                        (19., 7.),
                        (14., 2.),
                        (14., 7.),
                        (19., 7.),
                    ]),
                    stroke,
                );
                for y in [12., 16.] {
                    frame.stroke(&Path::line(p(9., y), p(15., y)), stroke);
                }
            }
            Self::Lead => {
                frame.stroke(
                    &lines(&[
                        (5., 17.),
                        (2., 6.),
                        (8., 10.),
                        (12., 3.),
                        (16., 10.),
                        (22., 6.),
                        (19., 17.),
                        (5., 17.),
                    ]),
                    stroke,
                );
                frame.stroke(&Path::line(p(6., 21.), p(18., 21.)), stroke);
            }
            Self::Check => {
                frame.stroke(&Path::circle(p(12., 12.), 9.), stroke);
                frame.stroke(&lines(&[(7., 12.), (11., 16.), (17., 9.)]), stroke);
            }
            Self::Plus => {
                frame.stroke(&Path::line(p(4., 12.), p(20., 12.)), stroke);
                frame.stroke(&Path::line(p(12., 4.), p(12., 20.)), stroke);
            }
            Self::Desk => {
                for x in [3., 14.] {
                    for y in [3., 14.] {
                        frame.stroke(&rounded(x, y, 7., 7., 1.6), stroke);
                    }
                }
            }
            Self::Chat => {
                frame.stroke(
                    &Path::new(|path| {
                        path.move_to(p(6., 18.));
                        path.line_to(p(3., 21.));
                        path.line_to(p(3., 7.));
                        path.arc_to(p(3., 4.), p(6., 4.), 3.);
                        path.line_to(p(18., 4.));
                        path.arc_to(p(21., 4.), p(21., 7.), 3.);
                        path.line_to(p(21., 15.));
                        path.arc_to(p(21., 18.), p(18., 18.), 3.);
                        path.close();
                    }),
                    stroke,
                );
                frame.stroke(&Path::line(p(8., 11.), p(16., 11.)), stroke);
            }
            Self::Archive => {
                frame.stroke(&rounded(2., 4., 20., 4., 1.), stroke);
                frame.stroke(
                    &lines(&[(4., 8.), (4., 20.), (20., 20.), (20., 8.)]),
                    stroke,
                );
                frame.stroke(&Path::line(p(10., 12.), p(14., 12.)), stroke);
            }
            Self::Bot => {
                frame.stroke(&rounded(3., 7., 18., 13., 4.), stroke);
                frame.stroke(&lines(&[(9., 3.), (12., 3.), (12., 7.)]), stroke);
                for x in [9., 15.] {
                    frame.stroke(&Path::line(p(x, 12.), p(x, 15.)), stroke);
                }
            }
            Self::Monitor => {
                frame.stroke(&rounded(2., 4., 20., 13., 2.), stroke);
                frame.stroke(&Path::line(p(12., 17.), p(12., 21.)), stroke);
                frame.stroke(&Path::line(p(8., 21.), p(16., 21.)), stroke);
            }
            Self::Sliders => {
                for (x, y) in [(8., 7.), (16., 17.)] {
                    frame.stroke(&Path::line(p(3., y), p(x - 3., y)), stroke);
                    frame.stroke(&Path::line(p(x + 3., y), p(21., y)), stroke);
                    frame.stroke(&Path::circle(p(x, y), 3.), stroke);
                }
            }
            Self::Network => {
                frame.stroke(
                    &lines(&[(5., 15.), (5., 12.), (19., 12.), (19., 15.)]),
                    stroke,
                );
                frame.stroke(&Path::line(p(12., 8.), p(12., 12.)), stroke);
                for (x, y) in [(9., 2.), (2., 15.), (16., 15.)] {
                    frame.stroke(&rounded(x, y, 6., 6., 1.5), stroke);
                }
            }
            Self::Clip => frame.stroke(
                &Path::new(|path| {
                    path.move_to(p(20., 11.));
                    path.line_to(p(11., 20.));
                    path.bezier_curve_to(p(5., 26.), p(-2., 17.), p(4., 12.));
                    path.line_to(p(13., 3.));
                    path.bezier_curve_to(p(17., -1.), p(23., 4.), p(19., 8.));
                    path.line_to(p(10., 17.));
                    path.bezier_curve_to(p(8., 19.), p(5., 16.), p(7., 14.));
                    path.line_to(p(15., 6.));
                }),
                stroke,
            ),
            Self::Compare => {
                frame.stroke(&rounded(2., 4., 20., 16., 2.), stroke);
                frame.stroke(&Path::line(p(12., 4.), p(12., 20.)), stroke);
            }
        }
        vec![frame.into_geometry()]
    }
}
