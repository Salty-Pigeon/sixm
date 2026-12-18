use serde_json::json;
use sixm_script::{Limits, Vm};

const SERVER: &str = include_str!("../../../apps/sixm-server/resources/voice/server.luau");
const CLIENT: &str = include_str!("../../../apps/sixm-server/resources/voice/client.luau");

fn vm(limits: Limits, fixture: &str, script: &str) -> Vm {
    let vm = Vm::new("voice", limits, |_| {}).unwrap();
    vm.load("fixture", fixture).unwrap();
    vm.load("script", script).unwrap();
    vm
}

#[test]
fn the_server_tells_each_player_their_range_without_changing_it() {
    let vm = vm(Limits::SERVER, r#"
        clock, sent, set = 0, {}, {}
        local metres = {[0]=8, [1]=30, [2]=60}
        function now() return clock end
        function notice() end
        voice = {set_mode=function(id, mode) table.insert(set, {id, mode}); return metres[mode] end, on_channels=function() return false end}
        function net.emit(...) table.insert(sent, {...}) end
    "#, SERVER);
    let ask = |clock: u32, from: u32| {
        vm.load("time", &format!("clock = {clock}")).unwrap();
        let errors = vm.fire_net("voice:ask", Some(from), &[]);
        assert!(errors.is_empty(), "{errors:?}");
    };
    // A new session is in normal: asking keeps it there.
    ask(0, 4);
    assert_eq!(vm.eval("return {set[1], sent[1]}").unwrap(), json!([[4, 1], [4, "voice:range", "normal", 30, true, false]]));
    // Choosing shout tells the map at once; asking again keeps shout.
    vm.command("voicerange", 4, &["shout".into()], "voicerange shout").unwrap().unwrap();
    assert_eq!(vm.eval("return sent[2]").unwrap(), json!([4, "voice:range", "shout", 60, true, false]));
    ask(5, 4);
    assert_eq!(vm.eval("return {set[#set], sent[3]}").unwrap(), json!([[4, 2], [4, "voice:range", "shout", 60, true, false]]));
    // At most once a second.
    ask(5, 4);
    assert_eq!(vm.eval("return #sent").unwrap(), json!(3));
    // Shout wraps to whisper. A duplicate in the same tick is ignored.
    for _ in 0..2 {
        assert!(vm.fire_net("voice:cycle", Some(4), &[]).is_empty());
    }
    assert_eq!(vm.eval("return {#sent, sent[4]}").unwrap(), json!([4, [4, "voice:range", "whisper", 8, true, false]]));
    // Gone, and back in a new session: normal again.
    assert!(vm.fire("player_left", &[json!({"id":4})]).is_empty());
    ask(9, 4);
    assert_eq!(vm.eval("return sent[5]").unwrap(), json!([4, "voice:range", "normal", 30, true, false]));
}

#[test]
fn joining_a_channel_does_not_change_the_range_the_server_tells() {
    let vm = vm(Limits::SERVER, r#"
        clock, sent, joined = 0, {}, {}
        function now() return clock end
        function notice() end
        voice = {
            set_mode=function(id, mode) return 30 end,
            on_channels=function() return false end,
            join=function(id, channel) table.insert(joined, {id, channel}); return true end,
            leave=function(id, channel) table.insert(joined, {id, -channel}); return true end,
        }
        function net.emit(...) table.insert(sent, {...}) end
    "#, SERVER);
    // Another resource's `emit` reaches this one's `on`.
    assert!(vm.fire("voice:join", &[json!(4), json!(7)]).is_empty());
    let errors = vm.fire_net("voice:ask", Some(4), &[]);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(vm.fire("voice:leave", &[json!(4), json!(7)]).is_empty());
    assert_eq!(vm.eval("return {joined, sent}").unwrap(), json!([[[4, 7], [4, -7]], [[4, "voice:range", "normal", 30, true, false]]]));
}

#[test]
fn voice_key_cycles_and_listeners_only_show_while_talking() {
    let vm = vm(Limits::CLIENT, r#"
        live, pressed, clock = false, true, 0
        function now() return clock end
        function me() return {id=1} end
        function player() return nil end
        function players() return {} end
        function IsNuiReady() return true end
        function SendNUIMessage(m) hud=m; return true end
        function net.emit(event) request=event end
        input = {action_pressed=function(k) return pressed and k=="voicemap" end}
        voice = {talking=function() return live end}
    "#, CLIENT);
    assert!(vm.fire_net("voice:range", None, &[json!("normal"), json!(30), json!(true)]).is_empty());
    assert!(vm.fire("tick", &[]).is_empty());
    assert_eq!(vm.eval("return {request,hud.type,hud.live}").unwrap(), json!(["voice:cycle","voice-hud",false]));
    vm.load("speak", "pressed=false; live=true; clock=1").unwrap();
    assert!(vm.fire("tick", &[]).is_empty());
    assert_eq!(vm.eval("return request").unwrap(), json!("voice:audience"));
    assert!(vm.fire_net("voice:listeners", None, &[json!(["Near"]), json!(true)]).is_empty());
    assert!(vm.fire("tick", &[]).is_empty());
    assert_eq!(vm.eval("return {hud.names,hud.team}").unwrap(), json!([["Near"],true]));
    vm.load("eliminated", "pressed=true; request=nil").unwrap();
    assert!(vm.fire_net("voice:range", None, &[json!("normal"), json!(30), json!(false), json!(true)]).is_empty());
    assert!(vm.fire("tick", &[]).is_empty());
    assert_eq!(vm.eval("return {hud.deadChat,hud.key,hud.preset,request}").unwrap(), json!([true,"",false,"voice:audience"]));
    vm.load("stop", "live=false; request=nil").unwrap();
    assert!(vm.fire("tick", &[]).is_empty());
    assert_eq!(vm.eval("return request == nil").unwrap(), json!(true));
    assert!(vm.fire_net("voice:range", None, &[json!("normal"), json!(30), json!(true), json!(false)]).is_empty());
    assert!(vm.fire("tick", &[]).is_empty());
    assert_eq!(vm.eval("return {hud.deadChat,request}").unwrap(), json!([false,"voice:cycle"]));
    assert!(vm.fire("tick", &[]).is_empty());
    assert_eq!(vm.eval("return hud.names == nil and not hud.live").unwrap(), json!(true));
}
