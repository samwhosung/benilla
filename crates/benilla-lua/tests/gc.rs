//! The collector: garbage goes, what is reachable stays intact, weak tables drop their dead.

use benilla_lua::Value;

fn run(vm: &mut benilla_lua::Vm, src: &str) -> String {
    match vm.exec(src.as_bytes(), b"=t") {
        Ok(v) => v.first().map_or(String::new(), |&v| vm.display(v)),
        Err(e) => format!("<raised> {}", vm.display(e)),
    }
}

#[test]
fn garbage_is_swept_and_reachable_values_survive() {
    let mut vm = benilla_lua::new_state();
    run(
        &mut vm,
        "keep = {} for i = 1, 20000 do local t = {i, tostring(i)} if math.mod(i, 100) == 0 then table.insert(keep, t) end end",
    );
    vm.full_gc();
    let tables = vm.heap.counts()[1];
    assert!(
        tables < 1000,
        "20000 garbage tables should be gone, {tables} live"
    );
    assert_eq!(
        run(&mut vm, "local s = 0 for _, t in ipairs(keep) do s = s + t[1] assert(t[2] == tostring(t[1])) end return getn(keep) .. ':' .. s"),
        "200:2010000"
    );
}

#[test]
fn closures_keep_their_upvalues_through_collections() {
    let mut vm = benilla_lua::new_state();
    vm.gc_stress = true;
    let r = run(
        &mut vm,
        "local fs = {} for i = 1, 50 do local s = string.rep('x', i) fs[i] = function() return s end end \
         local junk = {} for i = 1, 500 do junk[i] = {tostring(i)} end junk = nil \
         local n = 0 for i = 1, 50 do n = n + string.len(fs[i]()) end return n",
    );
    assert_eq!(r, "1275");
}

#[test]
fn weak_tables_drop_dead_entries() {
    let mut vm = benilla_lua::new_state();
    run(
        &mut vm,
        "wk = setmetatable({}, {__mode = 'k'}) wv = setmetatable({}, {__mode = 'v'}) \
         held = {} for i = 1, 10 do local k = {} wk[k] = i wv[i] = {} if i <= 3 then held[i] = k end end \
         wv[11] = 'strings stay'",
    );
    vm.full_gc();
    assert_eq!(
        run(&mut vm, "local a, b = 0, 0 for k in pairs(wk) do a = a + 1 end for k in pairs(wv) do b = b + 1 end return a .. ',' .. b .. ',' .. tostring(wv[11])"),
        "3,1,strings stay"
    );
}

#[test]
fn a_freed_string_slot_is_safe_to_reuse_as_a_key() {
    let mut vm = benilla_lua::new_state();
    // Keys die, their nodes stay with nil values; new strings take the slots.
    run(
        &mut vm,
        "t = {} for i = 1, 300 do t['key' .. i] = i end for i = 1, 300 do t['key' .. i] = nil end",
    );
    vm.full_gc();
    assert_eq!(
        run(&mut vm, "for i = 1, 300 do t['new' .. i] = i end local n = 0 for k, v in pairs(t) do n = n + v end return n .. ',' .. t.new150"),
        "45150,150"
    );
    let _ = Value::Nil;
}

/// Forks share their prototypes: a collection in one must not stop the other marking the
/// constants of the code they share.
#[test]
fn forks_sharing_code_each_keep_its_constants() {
    let mut a = benilla_lua::new_state();
    run(
        &mut a,
        "function f() return 'a constant string, longer than inline' .. 1 end",
    );
    let mut b = a.clone();
    for _ in 0..4 {
        a.full_gc();
        b.full_gc();
        // Churn, so a freed constant's slot is reused.
        run(&mut a, "for i = 1, 2000 do local s = 'x' .. i end");
        run(&mut b, "for i = 1, 2000 do local s = 'y' .. i end");
    }
    let want = "a constant string, longer than inline1";
    assert_eq!(run(&mut a, "return f()"), want);
    assert_eq!(run(&mut b, "return f()"), want);
}

/// The built-in `next` stays a root with no global naming it: a generic `for` steps a table in
/// place when its iterator is that function, so a new function taking its freed id would be
/// stepped as `next` instead of called.
#[test]
fn the_builtin_next_outlives_its_globals() {
    {
        let mut vm = benilla_lua::new_state();
        run(&mut vm, "next = nil pairs = nil ipairs = nil foreach = nil");
        vm.full_gc();
        assert_eq!(
            run(
                &mut vm,
                "local stubs = {} for i = 1, 2000 do stubs[i] = function(t, k) return nil end end \
                 local n = 0 for i = 1, 2000 do for k in stubs[i], {1, 2, 3} do n = n + 1 end end \
                 return n",
            ),
            "0"
        );
    }
}

/// `ipairs` reads the global `ipairs` as its iterator (`0x702d15`), by the name the VM interned at
/// start: a script that clears the global and sets it again after a collection still gets it.
#[test]
fn ipairs_finds_its_global_after_it_is_cleared_and_collected() {
    let mut vm = benilla_lua::new_state();
    run(&mut vm, "f = ipairs ipairs = nil");
    vm.full_gc();
    vm.full_gc();
    run(
        &mut vm,
        "local t = {} for i = 1, 4096 do t['g' .. i] = i end",
    );
    run(&mut vm, "ipairs = f");
    assert_eq!(run(&mut vm, "return type(ipairs({}))"), "function");
}

/// A vararg call's `arg` table is counted, but the client's `adjust_varargs` never checks the
/// collector (`0x6f6200`..`0x6f6366`): a loop of nothing but vararg calls collects nothing, and
/// the next check, a table made, collects what it left.
#[test]
fn vararg_calls_wait_for_the_next_check() {
    let mut vm = benilla_lua::new_state();
    vm.full_gc();
    let n = vm.heap.collections;
    run(
        &mut vm,
        "local function f(...) return arg.n end for i = 1, 200000 do f(i, i) end",
    );
    assert_eq!(vm.heap.collections, n, "no collection in the loop");
    let tables = vm.heap.counts()[1];
    assert!(tables >= 200000, "every `arg` table waits: {tables} live");
    run(&mut vm, "local t = {}");
    assert!(vm.heap.collections > n);
    assert!(vm.heap.counts()[1] < 50000, "the next check collects them");
}

/// A table's growth counts toward the heap, as `luaM_irealloc` (`0x6fc980`) counts it: an array
/// filled to a hundred thousand slots shows in `gcinfo` before any collection.
#[test]
fn table_growth_counts_toward_the_heap() {
    let mut vm = benilla_lua::new_state();
    let kb = run(
        &mut vm,
        "T = {} for i = 1, 100000 do T[i] = i end return gcinfo()",
    );
    let kb: f64 = kb.parse().unwrap();
    assert!(
        kb > 1000.0,
        "a 100000-slot array is over a megabyte, gcinfo says {kb} KB"
    );
}

/// The handler convention: the globals hold the given values for the call alone, and their
/// earlier values come back after it, after an error too, even when the call collected.
#[test]
fn a_call_with_globals_puts_them_back() {
    let mut vm = benilla_lua::new_state();
    vm.gc_stress = true;
    run(&mut vm, "this = {name = 'outer'} event = nil");
    let f = vm
        .load(
            b"Seen = this.name .. ':' .. event .. ':' .. arg1 collectgarbage() error('boom')",
            b"=handler",
        )
        .unwrap();
    let hf = vm.root(f);
    let t = vm.exec(b"return {name = 'frame'}", b"=t").unwrap()[0];
    let held = [hf, vm.root(t)];
    let name = |vm: &mut benilla_lua::Vm, s: &[u8]| {
        let v = vm.str(s);
        vm.root(v);
        v
    };
    let (this, event, arg1, ev) = (
        name(&mut vm, b"this"),
        name(&mut vm, b"event"),
        name(&mut vm, b"arg1"),
        name(&mut vm, b"PLAYER_LOGIN"),
    );
    let sets = [
        (this.as_str().unwrap(), t),
        (event.as_str().unwrap(), ev),
        (arg1.as_str().unwrap(), Value::Num(7.0)),
    ];
    let r = vm.call_with_globals(f, &sets, None);
    assert!(r.is_err(), "the handler's error is the answer");
    assert_eq!(run(&mut vm, "return Seen"), "frame:PLAYER_LOGIN:7");
    assert_eq!(
        run(
            &mut vm,
            "return this.name .. tostring(event) .. tostring(arg1)"
        ),
        "outernilnil"
    );
    for h in held {
        vm.unroot(h);
    }
}

fn kb(vm: &mut benilla_lua::Vm) -> f64 {
    run(vm, "return gcinfo()").parse().unwrap()
}

/// The collector counts memory as C's allocator does, as it grows: a table's resizes, a
/// compiled chunk's code, the value stack. Garbage that grows after it is made still brings the
/// collection that frees it.
#[test]
fn the_count_follows_every_growth_and_paces_the_collector() {
    let mut vm = benilla_lua::new_state();
    vm.full_gc();
    let tables = vm.heap.counts()[1];
    run(
        &mut vm,
        "for i = 1, 300 do local t = {} for j = 1, 4000 do t[j] = j end end",
    );
    let left = vm.heap.counts()[1] - tables;
    assert!(left < 50, "{left} garbage tables of 64 KB still live");

    // One table grown with no other written after it: its growth is counted where the
    // collector checks, so the next table made collects it.
    vm.full_gc();
    let tables = vm.heap.counts()[1];
    run(
        &mut vm,
        "local g = {} for j = 1, 200000 do g[j] = j end g = nil local x = {}",
    );
    assert_eq!(
        vm.heap.counts()[1] - tables,
        1,
        "the grown table still live"
    );

    let before = kb(&mut vm);
    run(&mut vm, "Big = {} for j = 1, 100000 do Big[j] = j end");
    let grown = kb(&mut vm) - before;
    assert!(grown >= 1500.0, "a 100000-slot table counted as {grown} KB");

    run(
        &mut vm,
        "Src = 'local x = 0 ' .. string.rep('x = x + 1 ', 20000)",
    );
    let before = kb(&mut vm);
    run(&mut vm, "Chunk = loadstring(Src)");
    let compiled = kb(&mut vm) - before;
    assert!(
        compiled >= 100.0,
        "40000 instructions counted as {compiled} KB"
    );

    let before = kb(&mut vm);
    run(
        &mut vm,
        "local function r(n) if n > 0 then return 1 + r(n - 1) end return 0 end r(4000)",
    );
    let stack = kb(&mut vm) - before;
    assert!(
        stack >= 100.0,
        "a stack 4000 calls deep counted as {stack} KB"
    );
}

/// A prototype holds its chunk's name and its locals' and upvalues' names as strings, which the
/// collector keeps and counts, as 5.0's `traverseproto` does.
#[test]
fn a_prototypes_names_are_strings_the_collector_keeps() {
    let mut vm = benilla_lua::new_state();
    vm.exec(
        b"local a_local_of_its_own = 1 function F() return a_local_of_its_own end",
        b"@Its\\Own\\Chunk.lua",
    )
    .unwrap();
    vm.full_gc();
    let before = vm.heap.bytes();
    for name in [&b"a_local_of_its_own"[..], b"@Its\\Own\\Chunk.lua"] {
        vm.heap.intern(name);
    }
    assert_eq!(
        vm.heap.bytes(),
        before,
        "each name is a live string already"
    );
}

/// A snapshot counts its own tables' growth, and the state it was taken from does not.
#[test]
fn a_snapshot_counts_its_own_growth() {
    let mut vm = benilla_lua::new_state();
    run(&mut vm, "collectgarbage(-1) Big = {}");
    let mut snap = vm.clone();
    let (before, snap_before) = (vm.heap.bytes(), snap.heap.bytes());
    run(&mut snap, "for j = 1, 100000 do Big[j] = j end");
    assert!(snap.heap.bytes() - snap_before >= 1500 * 1024);
    assert_eq!(
        vm.heap.bytes(),
        before,
        "the snapshot's growth counted here"
    );
}

/// A collection leaves a deleted key whose string lives (here the chunk's constant `k4`) in its
/// node, as the client's `traversetable` passes an empty entry by (`0x6f76be`): setting it again
/// takes the same node, with a collection between or none, the client's order for both. A number
/// key is never dead, and one equal to it keeps its bits.
#[test]
fn a_collected_deleted_key_is_set_again_in_its_node() {
    let mut vm = benilla_lua::new_state();
    let order = "local function order(t) local o = {} for k in pairs(t) do table.insert(o, k) end \
                 return table.concat(o, ' ') end ";
    let set = "local t = {} for i = 1, 5 do t['k' .. i] = i end t.k4 = nil ";
    assert_eq!(
        run(
            &mut vm,
            &format!("{order}{set} collectgarbage() t.k4 = 0 return order(t)")
        ),
        "k5 k1 k4 k3 k2"
    );
    assert_eq!(
        run(&mut vm, &format!("{order}{set} t.k4 = 0 return order(t)")),
        "k5 k1 k4 k3 k2"
    );
    assert_eq!(
        run(
            &mut vm,
            "local z = 0 local t = {} t[-z] = 1 t[0] = 2 local k = next(t) return 1 / k"
        ),
        "-1.#INF"
    );
}

/// A weak table's clearing removes the key (`removekey`, `0x6f79d0`, retags it `LUA_TNONE`), so
/// `next` from it raises (`luaH_index`, `0x6fa467`), the last step's key included; a key deleted
/// by a write stays valid through a collection.
#[test]
fn a_key_a_weak_table_cleared_is_invalid_for_next() {
    let mut vm = benilla_lua::new_state();
    assert_eq!(
        run(
            &mut vm,
            "local t = setmetatable({}, {__mode = 'v'}) t.gone = {} t.cut = 1 t.kept = 2 t.cut = nil \
             local k = next(t) while k ~= 'gone' do k = next(t, k) end \
             collectgarbage() \
             local ok, e = pcall(next, t, 'gone') \
             return tostring(pcall(next, t, 'cut')) .. ' ' .. tostring(ok) .. ' ' .. e .. ' ' .. tostring(t.gone)"
        ),
        "true false invalid key for `next' nil"
    );
}

/// A weak-keyed table's clearing marks every string key (`valismarked`, `0x6f79f0`), an empty
/// entry's too: the string survives the collection, so the same string rebuilt is still a key
/// `next` finds.
#[test]
fn a_weak_keyed_tables_empty_string_key_survives_a_collection() {
    let mut vm = benilla_lua::new_state();
    assert_eq!(
        run(
            &mut vm,
            "local t = setmetatable({}, {__mode = 'k'}) local a, b = 'wk', 'key' \
             t[a .. b] = 1 t[a .. b] = nil collectgarbage() \
             return tostring(pcall(next, t, a .. b))"
        ),
        "true"
    );
}

#[test]
fn a_metatables_index_follows_every_write_and_its_weak_clearing() {
    let mut vm = benilla_lua::new_state();
    // A metatable with no metatable of its own is written by `set`; one with a metatable by the
    // fast path's overwrite of an existing slot. Each read follows the `__index` just written.
    assert_eq!(
        run(
            &mut vm,
            "local out = '' for _, mm in ipairs({false, true}) do \
               local mt = {} if mm then setmetatable(mt, {}) end \
               local t = setmetatable({}, mt) \
               mt.__index = {k = 'a'} out = out .. t.k \
               mt.__index = {k = 'b'} out = out .. t.k \
               rawset(mt, '__index', {k = 'c'}) out = out .. t.k \
               mt.__index = function() return 'f' end out = out .. t.k \
               mt.__index = {k = 'd'} out = out .. t.k \
               mt.__index = nil out = out .. tostring(t.k) \
             end return out"
        ),
        "abcfdnilabcfdnil"
    );
    // A weak-valued metatable loses an `__index` table nothing else holds: the read finds no
    // `__index`, never the table that took the freed one's handle.
    run(
        &mut vm,
        "local mt = setmetatable({}, {__mode = 'v'}) mt.__index = {k = 'gone'} \
         T = setmetatable({}, mt) Seen = T.k",
    );
    vm.full_gc();
    assert_eq!(
        run(
            &mut vm,
            "Keep = {} for i = 1, 2000 do Keep[i] = {k = 'reused'} end return Seen .. ',' .. tostring(T.k)"
        ),
        "gone,nil"
    );
}

#[test]
fn a_pairs_step_overwrites_the_registers_above_its_variables() {
    let mut vm = benilla_lua::new_state();
    vm.gc_stress = true;
    // `x6` sits in the register a step of the loop below writes `v` into, above `k` and `v`:
    // once the first step runs, nothing holds its table, and the body's collection takes it.
    assert_eq!(
        run(
            &mut vm,
            "local wk = setmetatable({}, {__mode = 'k'}) local t = {a = 1} \
             do local x1, x2, x3, x4, x5, x6 = 1, 2, 3, 4, 5, {} wk[x6] = true end \
             for k, v in pairs(t) do local y = {} end \
             return tostring(next(wk) == nil)"
        ),
        "true"
    );
}
