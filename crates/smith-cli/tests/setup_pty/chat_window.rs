//! The chat itself in a real terminal: too small a window, and no persistence.

use super::{FAKE_CONFIG, Fixture};

#[test]
fn profile_and_model_switches_without_persistence_leave_the_session_open() {
    let fixture = Fixture::new();
    fixture.configure_user(&format!(
        r#"profile_order = ["dev", "review"]
{FAKE_CONFIG}
[profiles.review]
extends = "dev"
posture = "review"
[models."local/another-model"]
context_tokens = 128000
max_input_tokens = 124000
max_output_tokens = 4096
[persistence]
enabled = false
"#
    ));
    let interaction = r#"
expect {
    -exact "Ask Smith to do anything" {}
    timeout { exit 124 }
    eof { exit 125 }
}
foreach command [list "\t" "/model local/another-model\r"] {
    send -- $command
    expect {
        -exact "persistence" {}
        timeout { exit 124 }
        eof { exit 125 }
    }
    # Clear the transient message before testing the next command.
    send -- "still here"
    expect {
        -exact "still here" {}
        timeout { exit 124 }
        eof { exit 125 }
    }
    send -- "\025"
}
send -- "/quit\r"
expect {
    -exact "TERMINAL_RESTORED" {}
    timeout { exit 124 }
    eof { exit 125 }
}
"#;
    let Some(output) = fixture.run_expect("--no-color --no-motion", interaction) else {
        return;
    };
    assert!(
        output.status.success(),
        "screen: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn undersized_terminal_ignores_input_until_the_composer_is_visible() {
    let fixture = Fixture::new();
    fixture.configure_fake();
    let interaction = r#"
expect {
    -exact "small" {}
    timeout { exit 124 }
    eof { exit 125 }
}
# Hidden input must neither execute a command nor leave a draft behind.
send -- "/quit\r\033\[200~hidden paste\033\[201~"
after 200
exec stty rows 24 cols 80 < $spawn_out(slave,name)
expect {
    -exact "anything" {}
    timeout { exit 124 }
    eof { exit 125 }
}
send -- "/quit\r"
expect {
    -exact "TERMINAL_RESTORED" {}
    timeout { exit 124 }
    eof { exit 125 }
}
"#;
    let Some(output) = fixture.run_expect_sized("--no-color --no-motion", interaction, 24, 39)
    else {
        return;
    };
    assert!(
        output.status.success(),
        "screen: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
