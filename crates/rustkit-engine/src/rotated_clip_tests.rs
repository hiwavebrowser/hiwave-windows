//! ROTATED-CLIP: `overflow: hidden` did not clip a rotated or skewed
//! descendant. The renderer brought the clip back into the quad's document
//! space as the bounding box of the inverse-mapped clip rect, which at 45deg
//! is far larger than the clip, so the quad painted outside its clipper
//! (ebay.com's hero gradient covered the header). Each case is a 200x100
//! blue clipper holding a 300x300 red square:
//! 1. rotated 45deg;
//! 2. a rounded clipper (40px radius);
//! 3. nested transforms (a rotated wrapper around a translated, rotated box);
//! 4. a scale only (the axis-aligned path, unchanged).
//! Expected pixels (`x,y:r,g,b`) from Chrome for Testing 148.0.7778.216,
//! 800 x 600, sampled away from antialiased edges.

use super::*;
use crate::script_net_tests::serve_routes;

const PAGE: &str = "<!doctype html><body style='margin:0;background:#fff'><style>.c{position:absolute;overflow:hidden;width:200px;height:100px;background:#00f}.r{position:absolute;left:0;top:0;width:300px;height:300px;background:#f00;transform:rotate(45deg)}</style><div class=c style='left:20px;top:20px'><div class=r></div></div><div class=c style='left:300px;top:20px;border-radius:40px'><div class=r style='left:-50px;top:-100px'></div></div><div class=c style='left:20px;top:200px'><div style='transform:rotate(30deg)'><div class=r style='position:relative;transform:translateX(60px) rotate(15deg)'></div></div></div><div class=c style='left:300px;top:200px'><div class=r style='transform:scale(2,1.5)'></div></div></body>";

const POINTS: [(u32, u32); 19] = [
    (120, 10), (120, 150), (250, 60), (25, 25), (110, 60), (215, 25),
    (302, 22), (497, 22), (400, 70), (400, 10),
    (120, 190), (120, 310), (30, 210), (100, 250), (210, 250),
    (305, 205), (495, 295), (400, 250), (550, 250),
];

#[test]
fn overflow_hidden_clips_a_rotated_descendant_where_it_lands() {
    let server = serve_routes(vec![("/", "text/html", PAGE.to_string())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 800, height: 600 })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    let (w, _h, rgba) = engine.frame_rgba(view).expect("frame");
    let got = POINTS
        .iter()
        .map(|&(x, y)| {
            let i = ((y * w + x) * 4) as usize;
            format!("{x},{y}:{},{},{}", rgba[i], rgba[i + 1], rgba[i + 2])
        })
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(
        got,
        "120,10:255,255,255 120,150:255,255,255 250,60:255,255,255 25,25:0,0,255 110,60:255,0,0 \
         215,25:255,0,0 302,22:255,255,255 497,22:255,255,255 400,70:255,0,0 400,10:255,255,255 \
         120,190:255,255,255 120,310:255,255,255 30,210:0,0,255 100,250:0,0,255 210,250:255,0,0 \
         305,205:255,0,0 495,295:255,0,0 400,250:255,0,0 550,250:255,255,255"
    );
}
