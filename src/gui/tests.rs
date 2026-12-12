use super::*;

fn render(
    app: &mut App,
    ctx: &egui::Context,
    size: [f32; 2],
    scale: f32,
    wheel: Option<(egui::Pos2, f32)>,
) -> egui::FullOutput {
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(size[0], size[1]),
        )),
        events: wheel
            .map(|(point, _)| egui::Event::PointerMoved(point))
            .into_iter()
            .collect(),
        ..Default::default()
    };
    input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .native_pixels_per_point = Some(scale);
    ctx.run(input, |ctx| {
        ctx.input_mut(|input| input.smooth_scroll_delta.y = wheel.map_or(0.0, |(_, delta)| delta));
        app.draw(ctx);
    })
}

fn visible_text(output: &egui::FullOutput, label: &str) -> Option<egui::Rect> {
    output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                let bounds = text.visual_bounding_rect();
                clipped.clip_rect.contains_rect(bounds).then_some(bounds)
            }
            _ => None,
        })
}

#[test]
fn scrolling_activity_keeps_the_progress_card_in_place() {
    let ctx = egui::Context::default();
    Theme::new(false).apply(&ctx, false, 0.0);
    let mut app = App::with_motion(0.0);
    app.session.status = Status::Done(TypingResult::Success);
    app.session.progress = Some((10, 10));
    let draw = |app: &mut App, wheel| render(app, &ctx, [620.0, 610.0], 1.0, wheel);
    let counter = "10 / 10 characters sent";
    let empty = draw(&mut app, None);
    let start = visible_text(&empty, counter).unwrap();
    let empty_log = visible_text(&empty, "No activity yet").unwrap();
    draw(&mut app, Some((empty_log.center(), -470.0)));
    assert_eq!(visible_text(&draw(&mut app, None), counter), Some(start));

    app.logs.extend((1..=30).map(|index| LogLine {
        time: "12:00:00".into(),
        message: format!("Entry {index}"),
    }));
    draw(&mut app, None);
    let at_bottom = draw(&mut app, None);
    let last_entry = visible_text(&at_bottom, "Entry 30").unwrap();
    draw(&mut app, Some((last_entry.center(), 1200.0)));
    let at_top = draw(&mut app, None);
    assert!(visible_text(&at_top, "Entry 1").is_some());
    assert_eq!(visible_text(&at_top, counter), Some(start));
}

#[test]
fn primary_actions_stay_visible_on_narrow_light_and_dark_windows_at_native_scale() {
    for scale in [1.0, 1.25, 1.5, 2.0] {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            Theme::new(dark).apply(&ctx, dark, 0.0);
            let mut app = App::with_motion(0.0);
            app.dark = dark;
            let output = render(&mut app, &ctx, [490.0, 500.0], scale, None);
            assert_eq!(output.pixels_per_point, scale);
            for label in ["Typing", "Settings", "Ready to type", "Start / resume"] {
                assert!(
                    visible_text(&output, label).is_some(),
                    "{label} at {scale}x, dark={dark}"
                );
            }
            app.session.status = Status::Starting(Instant::now() + START_DELAY);
            let running = render(&mut app, &ctx, [385.0, 430.0], scale, None);
            assert!(
                visible_text(&running, "Cancel").is_some(),
                "cancel at {scale}x, dark={dark}"
            );
        }
    }
}

#[test]
fn new_session_resets_progress_even_if_target_is_empty() {
    let ready_at = Instant::now() + START_DELAY;
    let mut session = Session {
        status: Status::Done(TypingResult::Success),
        progress: Some((5, 5)),
    };
    session.apply(EngineEvent::Started { ready_at });
    assert_eq!(session.progress, None);
    assert_eq!(session.status, Status::Starting(ready_at));
    assert!(session.status.busy());
    session.apply(EngineEvent::Done(TypingResult::EmptyClipboard));
    assert!(!session.status.busy());
    assert_eq!(session.progress, None);
    assert_eq!(session.description().0, "Clipboard is empty");
}
