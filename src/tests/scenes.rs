//! Every `prs-live-*` scene fits a 960×600 window in each layout: no element drawn past the
//! window edge. New scenes need only the prefix to be covered.
use super::*;

const WINDOW: (f32, f32) = (960.0, 600.0);

#[test]
fn live_pull_request_scenes_fit_the_smallest_window_in_every_layout() {
    let scenes: Vec<_> = crate::app::SCENES
        .iter()
        .filter(|(name, _)| name.starts_with("prs-live-"))
        .collect();
    assert!(!scenes.is_empty(), "prs-live-list exists");
    for (name, scene) in scenes {
        for layout in crate::state::Layout::ALL {
            let past = overflow(*scene, layout, WINDOW);
            assert!(
                past.is_empty(),
                "{name} in {layout:?}: past the window edge: {past:#?}"
            );
        }
    }
}

/// Elements of `scene` in `layout` that show past the window edge. An element counts only
/// where its clipping ancestors (scroll views, clipped boxes) leave it visible; the window
/// itself is not taken as a clip.
/// Checked against `bound`, which is the window except in the self-test.
fn overflow(
    scene: fn(&mut State),
    layout: crate::state::Layout,
    (w, h): (f32, f32),
) -> Vec<String> {
    let mut rt = App::new(crate::spec()).headless_runtime(WINDOW, Env::new(true, 1.0));
    rt.update(|s, _| {
        scene(s);
        s.settings.layout = layout;
    });
    run(&mut rt, 0.5);
    let all = rt.elements();
    let shown = |i: usize| {
        let e = &all[i];
        let [mut x0, mut y0] = [e.rect[0], e.rect[1]];
        let [mut x1, mut y1] = [e.rect[0] + e.rect[2], e.rect[1] + e.rect[3]];
        let mut up = e.parent;
        while let Some(p) = up {
            let c = &all[p];
            if c.clips && c.parent.is_some() {
                x0 = x0.max(c.rect[0]);
                y0 = y0.max(c.rect[1]);
                x1 = x1.min(c.rect[0] + c.rect[2]);
                y1 = y1.min(c.rect[1] + c.rect[3]);
            }
            up = c.parent;
        }
        (x1 - x0 > 0.5 && y1 - y0 > 0.5).then_some([x0, y0, x1, y1])
    };
    (0..all.len())
        .filter(|&i| !all[i].exiting && !all[i].virtual_extent && all[i].opacity > 0.0)
        .filter_map(|i| shown(i).map(|r| (i, r)))
        .filter(|(_, [x0, y0, x1, y1])| *x0 < -0.5 || *y0 < -0.5 || *x1 > w + 0.5 || *y1 > h + 0.5)
        .map(|(i, r)| {
            format!(
                "{} {r:?}",
                all[i].key.clone().unwrap_or_else(|| all[i].path.clone())
            )
        })
        .collect()
}

#[test]
fn the_fit_check_reports_what_crosses_the_edge() {
    let scene = crate::app::SCENES
        .iter()
        .find(|(name, _)| *name == "prs-live-list")
        .unwrap()
        .1;
    let layout = crate::state::Layout::Sidebar;
    assert!(overflow(scene, layout, WINDOW).is_empty());
    // Rendered at 960 wide, everything on the right edge crosses an edge 40 points in.
    assert!(!overflow(scene, layout, (WINDOW.0 - 40.0, WINDOW.1)).is_empty());
}

/// Every scene fits a 960×600 window in each layout. The `prs-live-*` scenes are checked
/// above; this covers the rest, on every core at once, and lists every scene that crosses an
/// edge.
#[test]
fn every_scene_fits_the_smallest_window_in_every_layout() {
    let cases: Vec<_> = crate::app::SCENES
        .iter()
        .filter(|(name, _)| !name.starts_with("prs-live-"))
        .flat_map(|scene| crate::state::Layout::ALL.map(|layout| (scene, layout)))
        .collect();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let failures: Vec<String> = std::thread::scope(|scope| {
        let workers: Vec<_> = cases
            .chunks(cases.len().div_ceil(threads))
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .filter_map(|((name, scene), layout)| {
                            let past = overflow(*scene, *layout, WINDOW);
                            (!past.is_empty()).then(|| format!("{name} in {layout:?}: {past:#?}"))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers.into_iter().flat_map(|w| w.join().unwrap()).collect()
    });
    assert!(failures.is_empty(), "past the window edge at 960×600:\n{}", failures.join("\n"));
}
