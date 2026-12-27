//! `oceania-feeder status` output.

use std::{path::Path, time::Duration};

use oceania_feeder::{
    status::{self, Shared},
    tunnel::Kind,
};

#[test]
fn the_wait_is_rendered_from_next_attempt() {
    let st = Shared::new(Path::new("/etc/oceania-feeder/feeder.toml"), 30604, 30647);
    st.waiting(
        Kind::Beast,
        "The server is restarting.",
        Duration::from_secs(600),
    );
    let s = st.snapshot();
    assert!(
        !s.beast.message.contains("Trying again"),
        "{}",
        s.beast.message
    );
    let now = status::unix_now();
    let out = status::render(&s, now);
    assert!(
        out.contains("The server is restarting. Next attempt in 10 minutes."),
        "{out}"
    );
    let out = status::render(&s, now + 300);
    assert!(out.contains("Next attempt in 5 minutes."), "{out}");
    let out = status::render(&s, now + 900);
    assert!(out.contains("Next attempt any moment now."), "{out}");
}
