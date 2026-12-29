//! The opt-in low-poly look fills in what a shot leaves out, and nothing else.

use sculta_cine::parse_shot;

const SHOT: &str = r#"{"width": 64, "height": 64, "frames": [1, 1], "models": [],
  "cameras": [{"start": 1, "lens": 50, "eye": [0, -5, 2], "target": [0, 0, 0]}] MORE}"#;

fn parse(more: &str, style: Option<&str>) -> Result<sculta_cine::shot::Shot, String> {
    let shot = parse_shot(&SHOT.replace("MORE", more), style)?;
    shot.validate()?;
    Ok(shot)
}

#[test]
fn it_lights_a_shot_that_has_no_lights() {
    assert!(parse("", None).expect("plain").lights.is_empty());
    for shot in [parse(r#", "style": "lowpoly""#, None), parse("", Some("lowpoly")), parse(r#", "style": "lowpoly", "lowpoly": {"mood": "dusk"}"#, None)] {
        let shot = shot.expect("styled");
        assert_eq!(shot.lights.len(), 2);
        assert!(shot.ao.is_some());
    }
}

#[test]
fn settings_in_the_file_win() {
    let own = r#", "style": "lowpoly", "samples": 3, "lights": [], "ao": {"radius": 2}"#;
    let shot = parse(own, None).expect("styled");
    let ao = shot.ao.as_ref().expect("ao");
    assert_eq!((shot.samples, shot.lights.len(), ao.radius, ao.strength), (3, 0, 2.0, 1.1));
}

#[test]
fn bad_requests_are_refused() {
    assert!(parse(r#", "style": "lowpoly", "lowpoly": {"mood": "noir"}"#, None).is_err());
    assert!(parse(r#", "style": "ps1""#, Some("lowpoly")).is_err());
}
