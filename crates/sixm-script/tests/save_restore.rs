use sixm_script::{Limits, Vm};

fn run_restore(setup: &str, check: &str) {
    let script = include_str!("../../../apps/sixm-server/resources/save/client.luau");
    let vm = Vm::new("save-test", Limits::CLIENT, |_| {}).unwrap();
    vm.load("save-restore", &format!("{setup}\n{script}\n{check}"))
        .unwrap();
}

#[test]
fn reconnect_only_restores_position_when_the_player_has_moved() {
    let setup = r#"
        local handler
        local pos = {x=4,y=5,z=6}
        local local_player = true
        local calls = 0
        -- save also listens for save:dress (clothes again after a death).
        net = {on = function(event, cb) if event == "save:restore" then handler = cb end end, emit = function() end}
        teleport = {to = function() calls += 1 end}
        function me() return if local_player then {id=1} else nil end
        function player(id) assert(id == 1); return {pos=pos} end
        function set_interval() end
        function set_timeout() end
    "#;
    let check = r#"
        handler({x=4,y=5,z=6})
        handler({x=4.1,y=5,z=6})
        assert(calls == 0, "already there: no engine teleport")
        handler({x=4,y=5,z=6.5})
        assert(calls == 1, "a different level still restores the position")
        pos = nil
        handler({x=4,y=5,z=6})
        assert(calls == 2, "missing coordinates must not skip a restore")
        local_player = false
        handler({x=4,y=5,z=6})
        assert(calls == 3, "missing local player must not skip a restore")
    "#;
    run_restore(setup, check);
}

#[test]
fn restoring_position_ped_or_clothes_is_quiet_and_resumes_saving() {
    let setup = r#"
        local handlers, tick, change = {}, nil, nil
        local notices, looks = 0, 0
        net = {
            on = function(event, cb) handlers[event] = cb end,
            emit = function(name) if name == "save:look" then looks += 1 end end,
        }
        ui = { notify = function() notices += 1 end }
        teleport = { busy = function() return false end, to = function() end }
        function me() return nil end
        function set_interval(_, cb) tick = cb end
        function set_timeout(ms, cb) if ms == 12000 then change = cb end end
        local model, clothes
        skin = {
            set = function(ped) model = ped end,
            current = function() return model end,
            outfit = function(items)
                if not items then return clothes end
                clothes = items
                return true
            end,
            outfit_done = function() return 1, 1 end,
        }
    "#;
    let check = r#"
        handlers["save:restore"]({x=1, y=2, z=3})
        tick()
        tick()
        assert(looks == 1 and notices == 0, "position restored quietly")

        handlers["save:restore"]({outfit={items={"1234"}}})
        for _ = 1, 5 do tick() end
        assert(clothes.items[1] == "1234" and looks == 2 and notices == 0, "outfit restored quietly")

        handlers["save:dress"]({items={"5678"}})
        for _ = 1, 4 do tick() end
        assert(clothes.items[1] == "5678" and looks == 3 and notices == 0, "redressed quietly")

        handlers["save:restore"]({ped="abcd"})
        tick()
        tick()
        assert(model == "abcd" and looks == 3, "wait for model change before saving")
        change()
        tick()
        assert(looks == 4 and notices == 0, "model restored quietly")
    "#;
    run_restore(setup, check);
}
