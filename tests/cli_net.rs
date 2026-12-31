use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::{self, Command};

fn awarec_bin() -> &'static str {
    env!("CARGO_BIN_EXE_awarec")
}

#[test]
fn cli_net_bridge_loopback_reliable_unreliable_broadcast_disconnect_and_contracts() {
    let dir = env::temp_dir().join(format!("awarec_cli_net_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");

    // 1. Scaffold project via `awarec init` and verify net bridge files exist.
    let init_out = Command::new(awarec_bin())
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("run awarec init");
    assert!(
        init_out.status.success(),
        "awarec init failed: {}",
        String::from_utf8_lossy(&init_out.stderr)
    );
    assert!(dir.join("os_bridge/net.aware").is_file());
    assert!(dir.join("os_bridge/net_bridge.h").is_file());
    assert!(dir.join("os_bridge/net_bridge.c").is_file());

    // 2. Verify `awarec api os_bridge/net.aware` exposes clean public API without raw externs.
    let api_out = Command::new(awarec_bin())
        .args(["api", "os_bridge/net.aware"])
        .current_dir(&dir)
        .output()
        .expect("run awarec api");
    assert!(
        api_out.status.success(),
        "awarec api failed: {}",
        String::from_utf8_lossy(&api_out.stderr)
    );
    let api_txt = String::from_utf8_lossy(&api_out.stdout);
    assert!(api_txt.contains("struct NetEvent { kind: Int, peer_handle: Int, channel: Int, payload: String }"), "got:\n{api_txt}");
    assert!(api_txt.contains("fn net_poll(host_handle: Int, timeout_ms: Int) -> NetEvent r [] w [Net]"), "got:\n{api_txt}");
    assert!(!api_txt.contains("aware_net_"), "internal extern leaked:\n{api_txt}");

    // 3. Verify Rule 3 enforces `w [Net]` contract.
    let bad_contract = dir.join("bad_net_contract.aware");
    fs::write(
        &bad_contract,
        r#"import "os_bridge/net.aware";

fn main() -> Int r [] w [] {
    let ok = net_init();
    if (ok) {
        return 0;
    }
    return 1;
}
"#,
    )
    .unwrap();
    let bad_check = Command::new(awarec_bin())
        .args(["check", "--json", "bad_net_contract.aware"])
        .current_dir(&dir)
        .output()
        .expect("run awarec check on bad net contract");
    assert!(!bad_check.status.success(), "missing w [Net] must fail Stage 3");
    let bad_json = String::from_utf8_lossy(&bad_check.stdout);
    assert!(
        bad_json.contains("E0304") && bad_json.contains("Net"),
        "expected E0304 Net contract error, got:\n{bad_json}"
    );

    // 4. Verify zero symbol collisions alongside gfx3d.aware and audio.aware.
    let coexist = dir.join("coexist_check.aware");
    fs::write(
        &coexist,
        r#"import "os_bridge/net.aware";
import "os_bridge/audio.aware";
import "os_bridge/gfx3d.aware";

fn main() -> Int r [Display] w [Net, Audio, Display] {
    let n_ok = net_init();
    let a_ok = audio_init();
    let w = gfx3d_window_width();
    net_shutdown();
    audio_shutdown();
    if (n_ok && a_ok && w >= 0) {
        return 0;
    }
    return 0;
}
"#,
    )
    .unwrap();
    let coexist_check = Command::new(awarec_bin())
        .args(["check", "--json", "coexist_check.aware"])
        .current_dir(&dir)
        .output()
        .expect("run awarec check on coexistence file");
    assert!(
        coexist_check.status.success(),
        "net+audio+gfx3d coexistence check failed:\n{}",
        String::from_utf8_lossy(&coexist_check.stdout)
    );
    assert_eq!(String::from_utf8_lossy(&coexist_check.stdout).trim(), "[]");

    // 5. Full loopback server + client integration test in one compiled binary.
    let port: u16 = 41000 + ((process::id() % 15000) as u16);
    let main_src = format!(
        r#"import "os_bridge/net.aware";

fn make_long_chunk() -> String r [] w [] {{
    return "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
}}

fn main() -> Int r [] w [Net, OsConsole] {{
    // Idempotent init
    if (!net_init() || !net_init()) {{
        os_println("FAIL: net_init");
        return 1;
    }}

    // Bind server on loopback 127.0.0.1
    let mut port: Int = {port};
    let mut server: Int = -1;
    for attempt in 0..20 {{
        let candidate = net_host_create("127.0.0.1", port + attempt, 8, 4);
        if (candidate >= 0) {{
            server = candidate;
            port = port + attempt;
            break;
        }}
    }}
    if (server < 0) {{
        os_println("FAIL: net_host_create");
        net_shutdown();
        return 2;
    }}

    let client = net_client_create(4);
    if (client < 0) {{
        os_println("FAIL: net_client_create");
        net_host_destroy(server);
        net_shutdown();
        return 3;
    }}

    let client_peer = net_connect(client, "127.0.0.1", port, 4);
    if (client_peer < 0) {{
        os_println("FAIL: net_connect");
        net_host_destroy(client);
        net_host_destroy(server);
        net_shutdown();
        return 4;
    }}

    // Step 1: Complete SYN / SYN_ACK handshake with non-blocking polls
    let mut server_peer: Int = -1;
    let mut client_connected: Bool = false;
    for _ in 0..40 {{
        let sev = net_poll(server, 5);
        if (sev.kind == NET_EVENT_CONNECT) {{
            server_peer = sev.peer_handle;
        }}
        let cev = net_poll(client, 5);
        if (cev.kind == NET_EVENT_CONNECT && cev.peer_handle == client_peer) {{
            client_connected = true;
        }}
        if (server_peer >= 0 && client_connected) {{
            break;
        }}
    }}
    if (server_peer < 0 || !client_connected) {{
        os_println("FAIL: handshake");
        net_shutdown();
        return 5;
    }}

    // Step 2: Reliable send/receive round-trip (client -> server -> client)
    if (!net_send(client, client_peer, 0, true, "ping_reliable")) {{
        os_println("FAIL: client reliable send");
        net_shutdown();
        return 6;
    }}
    let mut got_ping: Bool = false;
    for _ in 0..30 {{
        let sev = net_poll(server, 5);
        if (sev.kind == NET_EVENT_RECEIVE && sev.peer_handle == server_peer && sev.channel == 0 && sev.payload == "ping_reliable") {{
            got_ping = true;
            break;
        }}
    }}
    if (!got_ping) {{
        os_println("FAIL: server did not receive ping_reliable");
        net_shutdown();
        return 7;
    }}

    if (!net_send(server, server_peer, 1, true, "pong_reliable")) {{
        os_println("FAIL: server reliable send");
        net_shutdown();
        return 8;
    }}
    let mut got_pong: Bool = false;
    for _ in 0..30 {{
        let cev = net_poll(client, 5);
        if (cev.kind == NET_EVENT_RECEIVE && cev.peer_handle == client_peer && cev.channel == 1 && cev.payload == "pong_reliable") {{
            got_pong = true;
            break;
        }}
    }}
    if (!got_pong) {{
        os_println("FAIL: client did not receive pong_reliable");
        net_shutdown();
        return 9;
    }}

    // Step 3: Unreliable send/receive on channel 2
    if (!net_send(client, client_peer, 2, false, "pos:12,34")) {{
        os_println("FAIL: unreliable send");
        net_shutdown();
        return 10;
    }}
    let mut got_unrel: Bool = false;
    for _ in 0..30 {{
        let sev = net_poll(server, 5);
        if (sev.kind == NET_EVENT_RECEIVE && sev.peer_handle == server_peer && sev.channel == 2 && sev.payload == "pos:12,34") {{
            got_unrel = true;
            break;
        }}
    }}
    if (!got_unrel) {{
        os_println("FAIL: server did not receive unreliable packet");
        net_shutdown();
        return 11;
    }}

    // Step 4: Broadcast from server to connected client
    net_broadcast(server, 0, true, "wave_start");
    let mut got_bcast: Bool = false;
    for _ in 0..30 {{
        let cev = net_poll(client, 5);
        if (cev.kind == NET_EVENT_RECEIVE && cev.channel == 0 && cev.payload == "wave_start") {{
            got_bcast = true;
            break;
        }}
    }}
    if (!got_bcast) {{
        os_println("FAIL: client did not receive broadcast");
        net_shutdown();
        return 12;
    }}

    // Step 5: Oversized payload (> 1200 bytes) rejected safely without crashing
    let mut oversized_rejected: Bool = false;
    brief {{
        let c64 = make_long_chunk();
        let c256 = c64 + c64 + c64 + c64;
        let c1280 = c256 + c256 + c256 + c256 + c256;
        let ok_big = net_send(client, client_peer, 0, true, c1280);
        if (!ok_big) {{
            oversized_rejected = true;
        }}
    }}
    if (!oversized_rejected) {{
        os_println("FAIL: oversized payload was not rejected");
        net_shutdown();
        return 13;
    }}

    // Step 6: Clean disconnect + ABA-safe stale peer handle rejection
    net_disconnect(client, client_peer);
    let mut client_disc: Bool = false;
    let mut server_disc: Bool = false;
    for _ in 0..30 {{
        let cev = net_poll(client, 5);
        if (cev.kind == NET_EVENT_DISCONNECT && cev.peer_handle == client_peer) {{
            client_disc = true;
        }}
        let sev = net_poll(server, 5);
        if (sev.kind == NET_EVENT_DISCONNECT && sev.peer_handle == server_peer) {{
            server_disc = true;
        }}
        if (client_disc && server_disc) {{
            break;
        }}
    }}
    if (!client_disc || !server_disc) {{
        os_println("FAIL: clean disconnect");
        net_shutdown();
        return 14;
    }}

    // Stale peer handle must fail cleanly
    if (net_send(client, client_peer, 0, true, "after_disc")) {{
        os_println("FAIL: stale peer handle accepted");
        net_shutdown();
        return 15;
    }}

    // Host destroy + stale host poll returns NET_EVENT_NONE
    net_host_destroy(client);
    net_host_destroy(server);
    let stale_ev = net_poll(server, 0);
    if (stale_ev.kind != NET_EVENT_NONE) {{
        os_println("FAIL: stale host poll");
        net_shutdown();
        return 16;
    }}

    // Idempotent shutdown
    net_shutdown();
    net_shutdown();

    os_println("NET_LOOPBACK_OK");
    return 0;
}}
"#
    );

    let main_path: PathBuf = dir.join("main.aware");
    fs::write(&main_path, main_src).unwrap();

    let run_out = Command::new(awarec_bin())
        .args(["run", "main.aware"])
        .current_dir(&dir)
        .env("CCACHE_DISABLE", "1")
        .output()
        .expect("run awarec run main.aware");

    let stdout = String::from_utf8_lossy(&run_out.stdout);
    let stderr = String::from_utf8_lossy(&run_out.stderr);
    let _ = fs::remove_dir_all(&dir);

    assert!(
        run_out.status.success(),
        "loopback net test failed (status={:?}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
        run_out.status
    );
    assert!(
        stdout.contains("NET_LOOPBACK_OK"),
        "expected NET_LOOPBACK_OK in stdout, got:\n{stdout}"
    );
}
