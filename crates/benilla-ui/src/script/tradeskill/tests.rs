use super::*;
use crate::script::UiScript;

/// A single-reagent, single-tool recipe fixture.
fn recipe(
    spell_id: u32,
    name: &str,
    difficulty: TradeSkillDifficulty,
    num_available: u32,
    group: Option<(u32, u32, &str)>,
) -> TradeSkillRecipe {
    TradeSkillRecipe {
        group: group.map(|(class, subclass, name)| (class, subclass, name.to_string())),
        spell_id,
        name: name.into(),
        difficulty,
        num_available,
        icon: Some(format!("Interface\\Icons\\Spell_{spell_id}")),
        min_made: 1,
        max_made: 1,
        cooldown: None,
        product_item: spell_id + 10_000,
        product_inv_type: 20, // Robe: folds to the Chest slot bit (4)
        // 0 everywhere, so ties fall through to the name; the ItemLevel test sets it.
        product_item_level: 0,
        reagents: vec![TradeSkillReagent {
            item: 2589,
            name: Some("Linen Cloth".into()),
            icon: Some("Interface\\Icons\\INV_Fabric_Linen_01".into()),
            need: 2,
            have: 10,
        }],
        tools: vec![("Anvil".into(), true)],
        icon_pending: None,
        tools_pending: Vec::new(),
    }
}

/// One "Cloth" group: row 1 the header, then Simple Robe (tier 0) and Bolt of Linen Cloth (tier 3).
fn two_recipe_state() -> TradeSkillState {
    TradeSkillState {
        line: 197,
        line_name: "Tailoring".into(),
        rank: 57,
        max_rank: 75,
        recipes: vec![
            recipe(
                2963,
                "Bolt of Linen Cloth",
                TradeSkillDifficulty::Trivial,
                5,
                Some((2, 1, "Cloth")),
            ),
            recipe(
                3919,
                "Simple Robe",
                TradeSkillDifficulty::Optimal,
                0,
                Some((2, 1, "Cloth")),
            ),
        ],
    }
}

/// Four groups: "Bolts" (class 1, a name tie within a tier); "Armor Kit" and "Zephyr Cloak"
/// (class 2, ordered by name against their subclass ids 5 and 1); a recipe with no group yet.
fn state() -> TradeSkillState {
    TradeSkillState {
        line: 197,
        line_name: "Tailoring".into(),
        rank: 57,
        max_rank: 75,
        recipes: vec![
            recipe(
                1,
                "Beta Bolt",
                TradeSkillDifficulty::Optimal,
                5,
                Some((1, 2, "Bolts")),
            ),
            recipe(
                2,
                "Alpha Bolt",
                TradeSkillDifficulty::Optimal,
                5,
                Some((1, 2, "Bolts")),
            ),
            recipe(
                3,
                "Zinc Chain",
                TradeSkillDifficulty::Trivial,
                5,
                Some((2, 5, "Armor Kit")),
            ),
            recipe(
                4,
                "Alpha Plate",
                TradeSkillDifficulty::Optimal,
                0,
                Some((2, 5, "Armor Kit")),
            ),
            recipe(
                5,
                "Wind Cloak",
                TradeSkillDifficulty::Medium,
                3,
                Some((2, 1, "Zephyr Cloak")),
            ),
            recipe(6, "Mystery Item", TradeSkillDifficulty::Easy, 1, None),
        ],
    }
}

/// Read `(name, type)` at a visible index.
fn row_kind(s: &mut UiScript, i: i64) -> (String, String) {
    s.eval::<(String, String)>(&format!("local n,t = GetTradeSkillInfo({i}) return n,t"))
        .unwrap()
}

#[test]
fn grouped_visible_rows_ordered_by_class_then_name_tie_then_tier_then_name() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 0);

    s.set_trade_skill(Some(state()));

    // 4 headers + 6 recipes = 10 visible rows.
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 10);

    let expect = [
        ("Bolts", "header"),
        ("Alpha Bolt", "optimal"), // tier tie -> name
        ("Beta Bolt", "optimal"),
        ("Armor Kit", "header"), // class tie -> name, not subclass id (5 > 1)
        ("Alpha Plate", "optimal"), // tier 0 before...
        ("Zinc Chain", "trivial"), // ...tier 3
        ("Zephyr Cloak", "header"),
        ("Wind Cloak", "medium"),
        ("", "header"), // the pending bucket sorts last, empty name
        ("Mystery Item", "easy"),
    ];
    for (i, (name, kind)) in expect.iter().enumerate() {
        assert_eq!(
            row_kind(&mut s, (i + 1) as i64),
            (name.to_string(), kind.to_string()),
            "row {}",
            i + 1
        );
    }
}

#[test]
fn collapse_hides_a_groups_entries_and_remaps_indices_incl_collapse_all() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(state()));

    // "Armor Kit" is header 4: its two recipes go, 10 -> 8, and it reports isExpanded nil.
    s.run("CollapseTradeSkillSubClass(4)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 8);
    let (name, _, _, expanded) = s
        .eval::<(String, String, i64, Option<i64>)>(
            "local n,t,a,e = GetTradeSkillInfo(4) return n,t,a,e",
        )
        .unwrap();
    assert_eq!((name.as_str(), expanded), ("Armor Kit", None));
    // "Zephyr Cloak" moves up from row 7 to row 5.
    assert_eq!(
        row_kind(&mut s, 5),
        ("Zephyr Cloak".into(), "header".into())
    );

    s.run("ExpandTradeSkillSubClass(4)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 10);

    // Id 0 folds every group: the 4 headers remain.
    s.run("CollapseTradeSkillSubClass(0)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 4);
    s.run("ExpandTradeSkillSubClass(0)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 10);
}

#[test]
fn pending_recipes_bucket_trailing_under_an_empty_header() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(state()));

    // Row 9 is the pending group's header.
    let (name, kind, avail, expanded) = s
        .eval::<(String, String, i64, Option<i64>)>(
            "local n,t,a,e = GetTradeSkillInfo(9) return n,t,a,e",
        )
        .unwrap();
    assert_eq!(
        (name.as_str(), kind.as_str(), avail, expanded),
        ("", "header", 0, Some(1))
    );
    assert_eq!(row_kind(&mut s, 10), ("Mystery Item".into(), "easy".into()));

    s.run("CollapseTradeSkillSubClass(9)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 9);
}

#[test]
fn header_and_entry_tuple_shapes() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(state()));

    let (name, kind, avail, expanded) = s
        .eval::<(String, String, i64, Option<i64>)>(
            "local n,t,a,e = GetTradeSkillInfo(1) return n,t,a,e",
        )
        .unwrap();
    assert_eq!(
        (name.as_str(), kind.as_str(), avail, expanded),
        ("Bolts", "header", 0, Some(1))
    );

    let (name, kind, avail, expanded) = s
        .eval::<(String, String, i64, Option<i64>)>(
            "local n,t,a,e = GetTradeSkillInfo(2) return n,t,a,e",
        )
        .unwrap();
    assert_eq!(
        (name.as_str(), kind.as_str(), avail, expanded),
        ("Alpha Bolt", "optimal", 5, None)
    );
}

#[test]
fn do_trade_skill_and_getters_no_op_on_a_header_index() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(state()));

    // Row 1 is a header: every per-recipe getter reads nil, zero or empty.
    assert!(s
        .eval::<bool>("return GetTradeSkillIcon(1) == nil")
        .unwrap());
    // But the made counts, which answer 1, 1 on a header and past the last row (`0x4fdd13`).
    assert_eq!(
        s.eval::<(i64, i64)>("return GetTradeSkillNumMade(1)")
            .unwrap(),
        (1, 1)
    );
    assert_eq!(
        s.eval::<(i64, i64)>("return GetTradeSkillNumMade(99)")
            .unwrap(),
        (1, 1)
    );
    assert!(s
        .eval::<bool>("return GetTradeSkillCooldown(1) == nil")
        .unwrap());
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillNumReagents(1)").unwrap(),
        0
    );
    assert!(s
        .eval::<bool>("return GetTradeSkillReagentInfo(1, 1) == nil")
        .unwrap());
    assert_eq!(s.arity("GetTradeSkillTools(1)").unwrap(), 0);

    s.run("DoTradeSkill(1, 5)").unwrap();
    assert!(
        s.take_trade_skill_dos().is_empty(),
        "a header index queues no craft"
    );
}

/// `SelectTradeSkill` (`0x4fd9b0` → `0x4fc9b0`) stores the row's spell id, and 0 when that id is
/// not above 0 (`jg` at `0x4fc9c9`), so a header row (spell -1) clears the selection; so does an
/// index past the rows, compared unsigned after `trunc(n) - 1` (`jae` at `0x4fc9b6`), 0 and a
/// negative included.
#[test]
fn select_trade_skill_on_a_header_or_past_the_rows_clears_the_selection() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(state()));
    let selected = |s: &UiScript| {
        s.eval::<i64>("return GetTradeSkillSelectionIndex()")
            .unwrap()
    };
    // Rows 1 and 4 are the "Bolts" and "Armor Kit" headers; there are 10 rows.
    for call in [
        "SelectTradeSkill(1)",
        "SelectTradeSkill(4)",
        "SelectTradeSkill(0)",
        "SelectTradeSkill(-1)",
        "SelectTradeSkill(11)",
    ] {
        s.run("SelectTradeSkill(2)").unwrap(); // "Alpha Bolt"
        assert_eq!(selected(&s), 2);
        s.run(call).unwrap();
        assert_eq!(selected(&s), 0, "{call}");
    }
    // A numeric string truncates as `_ftol` does: "3.9" is row 3, "Beta Bolt".
    s.run("SelectTradeSkill('3.9')").unwrap();
    assert_eq!(selected(&s), 3);
    // The header cleared the spell id (`0xbde044`) itself, so a re-push brings nothing back.
    s.run("SelectTradeSkill(1)").unwrap();
    s.set_trade_skill(Some(state()));
    assert_eq!(selected(&s), 0);
}

/// The fold verbs (`0x5000c0`, `0x500140`) read `trunc(index) - 1`: below 0 (`jns` at `0x5000f5`
/// and `0x500175`) folds or unfolds every group; otherwise `0x4fd650` must find a header row
/// there, and a recipe row or an index past the rows raises the verb's own line (`0x84e890`,
/// `0x84e8e8`) before any update.
#[test]
fn the_fold_verbs_raise_on_a_row_that_is_no_header_and_fold_every_group_below_one() {
    use crate::script::tick::heard;
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(state()));
    heard::listen(&s, &["TRADE_SKILL_UPDATE"], None);
    let err = |s: &UiScript, call: &str| {
        s.eval::<String>(&format!(
            "local ok, e = pcall(function() {call} end) return ok and 'ok' or tostring(e)"
        ))
        .unwrap()
    };
    let rows = |s: &UiScript| s.eval::<i64>("return GetNumTradeSkills()").unwrap();
    // Row 2 is "Alpha Bolt"; there are 10 rows.
    for (call, text) in [
        (
            "CollapseTradeSkillSubClass(2)",
            "Bad sub class in CollapseTradeSkillSubClass",
        ),
        (
            "CollapseTradeSkillSubClass(11)",
            "Bad sub class in CollapseTradeSkillSubClass",
        ),
        (
            "ExpandTradeSkillSubClass(2)",
            "Bad skill line in ExpandTradeSkillSubClass",
        ),
        (
            "ExpandTradeSkillSubClass(11)",
            "Bad skill line in ExpandTradeSkillSubClass",
        ),
    ] {
        let e = err(&s, call);
        assert!(e.contains(text), "{call}: {e}");
    }
    assert!(heard::take(&s).is_empty(), "a raise signals nothing");
    assert_eq!(rows(&s), 10);

    // 0, a negative and a fraction below 1 are every group: the 4 headers remain.
    for index in ["0", "-1", "-7.5", "0.5"] {
        assert_eq!(
            err(&s, &format!("CollapseTradeSkillSubClass({index})")),
            "ok"
        );
        assert_eq!(rows(&s), 4, "collapse {index}");
        assert_eq!(err(&s, &format!("ExpandTradeSkillSubClass({index})")), "ok");
        assert_eq!(rows(&s), 10, "expand {index}");
    }
    assert_eq!(heard::take(&s).len(), 8);
}

#[test]
fn get_trade_skill_sub_classes_returns_group_names_in_order() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    assert_eq!(
        s.arity("GetTradeSkillSubClasses()").unwrap(),
        0,
        "no window open, no groups"
    );

    s.set_trade_skill(Some(state()));
    assert_eq!(
        s.eval::<(String, String, String, String)>("return GetTradeSkillSubClasses()")
            .unwrap(),
        (
            "Bolts".into(),
            "Armor Kit".into(),
            "Zephyr Cloak".into(),
            "".into()
        )
    );
}

#[test]
fn selection_persists_across_collapse_and_a_regroup() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(state()));

    // Select "Wind Cloak" ("Zephyr Cloak"'s only recipe, row 8).
    s.run("SelectTradeSkill(8)").unwrap();
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSelectionIndex()")
            .unwrap(),
        8
    );

    // Folding "Bolts" above it moves Wind Cloak up two rows, and the selection follows.
    s.run("CollapseTradeSkillSubClass(1)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 8);
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSelectionIndex()")
            .unwrap(),
        6
    );
    s.run("ExpandTradeSkillSubClass(1)").unwrap();

    // Folding its own group (row 7) hides it: the index reads past the nine shown rows
    // (`0x4fc9e0` walks them all), and the selection stays...
    s.run("CollapseTradeSkillSubClass(7)").unwrap();
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSelectionIndex()")
            .unwrap(),
        10
    );
    // ...and comes back at row 8.
    s.run("ExpandTradeSkillSubClass(7)").unwrap();
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSelectionIndex()")
            .unwrap(),
        8
    );

    // A re-push (a reagent-count tick) keeps the same recipe selected, tracked by spell id.
    let mut ticked = state();
    ticked.recipes[4].num_available = 9; // Wind Cloak, spell 5
    s.set_trade_skill(Some(ticked));
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSelectionIndex()")
            .unwrap(),
        8
    );

    // A re-push without the recipe clears the selection.
    let mut without_wind_cloak = state();
    without_wind_cloak.recipes.remove(4);
    s.set_trade_skill(Some(without_wind_cloak));
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSelectionIndex()")
            .unwrap(),
        0
    );
}

#[test]
fn snapshot_feeds_the_api_tuples_through_the_visible_mapping() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(two_recipe_state()));

    assert_eq!(
        s.eval::<(String, i64, i64)>("return GetTradeSkillLine()")
            .unwrap(),
        ("Tailoring".into(), 57, 75)
    );
    // 1 header + 2 recipes; the first recipe row is 2 (Simple Robe, tier 0).
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 3);
    assert_eq!(s.eval::<i64>("return GetFirstTradeSkill()").unwrap(), 2);

    let (name, kind, avail, expanded) = s
        .eval::<(String, String, i64, Option<i64>)>(
            "local n,t,a,e = GetTradeSkillInfo(3) return n,t,a,e",
        )
        .unwrap();
    assert_eq!(
        (name.as_str(), kind.as_str(), avail, expanded),
        ("Bolt of Linen Cloth", "trivial", 5, None)
    );

    assert_eq!(
        s.eval::<String>("return GetTradeSkillIcon(3)").unwrap(),
        "Interface\\Icons\\Spell_2963"
    );
    assert_eq!(
        s.eval::<(i64, i64)>("return GetTradeSkillNumMade(3)")
            .unwrap(),
        (1, 1)
    );
    assert!(s
        .eval::<bool>("return GetTradeSkillCooldown(3) == nil")
        .unwrap());
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillNumReagents(3)").unwrap(),
        1
    );
    let (rname, ricon, need, have) = s
        .eval::<(String, String, i64, i64)>("return GetTradeSkillReagentInfo(3, 1)")
        .unwrap();
    assert_eq!(
        (rname.as_str(), ricon.as_str(), need, have),
        (
            "Linen Cloth",
            "Interface\\Icons\\INV_Fabric_Linen_01",
            2,
            10
        )
    );
    assert_eq!(
        s.eval::<i64>("return GetTradeskillRepeatCount()").unwrap(),
        1,
        "nothing armed"
    );
}

#[test]
fn selection_persists_across_a_repush_by_spell_id() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(two_recipe_state()));

    // Bolt of Linen Cloth (spell 2963) is row 3.
    s.run("SelectTradeSkill(3)").unwrap();
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSelectionIndex()")
            .unwrap(),
        3
    );

    // A reordered re-push: the engine re-sorts, and the selection follows the spell id to row 3.
    let mut reordered = two_recipe_state();
    reordered.recipes.swap(0, 1);
    s.set_trade_skill(Some(reordered));
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSelectionIndex()")
            .unwrap(),
        3
    );

    // A re-push without the recipe clears the selection.
    let mut without_2963 = two_recipe_state();
    without_2963.recipes.remove(0);
    s.set_trade_skill(Some(without_2963));
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSelectionIndex()")
            .unwrap(),
        0
    );
}

#[test]
fn do_trade_skill_drains_spell_id_and_count() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(two_recipe_state()));

    // Row 3 = Bolt of Linen Cloth (spell 2963).
    s.run("DoTradeSkill(3, 5)").unwrap();
    assert_eq!(s.take_trade_skill_dos(), vec![(2963, 5)]);
    assert!(s.take_trade_skill_dos().is_empty(), "drained");

    // Row 2 = Simple Robe (spell 3919, numAvailable 0): the count clamps to numAvailable
    // (`0x5002f8`), and the cast goes all the same (`0x500314`).
    s.run("DoTradeSkill(2) DoTradeSkill(2, 0)").unwrap();
    assert_eq!(s.take_trade_skill_dos(), vec![(3919, 0), (3919, 0)]);

    // A count that is no number reads as 1 (`0x5002c5`-`0x5002cc`), never a raise.
    s.run("DoTradeSkill(3, 'x') DoTradeSkill(3, {})").unwrap();
    assert_eq!(s.take_trade_skill_dos(), vec![(2963, 1), (2963, 1)]);

    s.run("DoTradeSkill(99)").unwrap();
    assert!(s.take_trade_skill_dos().is_empty());

    // Row 1 is the "Cloth" header.
    s.run("DoTradeSkill(1, 5)").unwrap();
    assert!(s.take_trade_skill_dos().is_empty());
}

/// The craft is `TryCastSpell`'s, behind the gate's tag 2 (`0x500314` → `0x6e4bc1`), but the repeat is
/// armed ahead of it (`0x500307`), so a macro's call outside an input event arms the repeat and
/// casts nothing, and the same call inside a key's body casts.
#[test]
fn do_trade_skill_arms_the_repeat_and_casts_only_inside_an_input_event() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(two_recipe_state()));
    s.run("SelectTradeSkill(3)").unwrap();

    s.run(r#"RunScript("DoTradeSkill(3, 5)")"#).unwrap();
    assert!(
        s.take_trade_skill_dos().is_empty(),
        "no input event: the cast is refused, silently"
    );
    assert_eq!(
        s.eval::<i64>("return GetTradeskillRepeatCount()").unwrap(),
        5,
        "the repeat was armed before the gate"
    );

    s.run_binding(r#"RunScript("DoTradeSkill(3, 5)")"#).unwrap();
    assert_eq!(s.take_trade_skill_dos(), vec![(2963, 5)]);
}

#[test]
fn no_snapshot_shapes_unknown_line_and_nil_info() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    assert_eq!(
        s.eval::<(String, i64, i64)>("return GetTradeSkillLine()")
            .unwrap(),
        ("UNKNOWN".into(), 0, 0)
    );
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 0);
    assert_eq!(s.eval::<i64>("return GetFirstTradeSkill()").unwrap(), 0);
    assert!(s
        .eval::<bool>("return GetTradeSkillInfo(1) == nil")
        .unwrap());
    assert!(s
        .eval::<bool>("return GetTradeSkillIcon(1) == nil")
        .unwrap());
    assert_eq!(
        s.eval::<(i64, i64)>("return GetTradeSkillNumMade(1)")
            .unwrap(),
        (1, 1)
    );
    assert!(s
        .eval::<bool>("return GetTradeSkillCooldown(1) == nil")
        .unwrap());
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillNumReagents(1)").unwrap(),
        0
    );
    assert!(s
        .eval::<bool>("return GetTradeSkillReagentInfo(1, 1) == nil")
        .unwrap());
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSelectionIndex()")
            .unwrap(),
        0
    );

    s.run("DoTradeSkill(1, 1)").unwrap();
    assert!(s.take_trade_skill_dos().is_empty(), "no window, no intent");

    s.run("CollapseTradeSkillSubClass(0) SelectTradeSkill(1)")
        .unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 0);
    // Row 1 is past an empty list, so `0x4fd650` finds no header and the fold raises.
    let e = s
        .run("ExpandTradeSkillSubClass(1)")
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("Bad skill line in ExpandTradeSkillSubClass"),
        "{e}"
    );
}

#[test]
fn get_trade_skill_tools_multivalue_shape() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    let mut t = two_recipe_state();
    t.recipes[0].tools = vec![("Anvil".into(), true), ("Mining Pick".into(), false)];
    s.set_trade_skill(Some(t));

    // Row 3 = Bolt of Linen Cloth (recipes[0]).
    let (a, b, c, d) = s
        .eval::<(String, Option<i64>, String, Option<i64>)>(
            "local a,b,c,d = GetTradeSkillTools(3) return a,b,c,d",
        )
        .unwrap();
    assert_eq!(
        (a.as_str(), b, c.as_str(), d),
        ("Anvil", Some(1), "Mining Pick", None)
    );

    // No tools: zero values, not one nil.
    let mut t2 = two_recipe_state();
    t2.recipes[0].tools.clear();
    s.set_trade_skill(Some(t2));
    assert_eq!(s.arity("GetTradeSkillTools(3)").unwrap(), 0);

    // A header row: zero values too.
    assert_eq!(s.arity("GetTradeSkillTools(1)").unwrap(), 0);
}

/// Persistence keyed by skill line (`0x4fc910`, `0xbde064`).
#[test]
fn close_reopen_keeps_state_for_the_same_line_and_resets_on_a_switch() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(two_recipe_state()));
    s.run("SelectTradeSkill(2)").unwrap(); // Simple Robe, the tier-0 row
    s.run("CollapseTradeSkillSubClass(1)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 1);

    let selected = s
        .eval::<i64>("return GetTradeSkillSelectionIndex()")
        .unwrap();
    s.run("CloseTradeSkill()").unwrap();
    assert_eq!(s.take_trade_skill_closes(), 1);
    assert!(!s.trade_skill_open());

    // `0x4fc870` zeroes only the open marker (`[0xbde040]`): `GetNumTradeSkills` (`0x4fd800`,
    // `[0xbde054]`) and the selection still answer the held list, through the app's close too.
    s.set_trade_skill(None);
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 1);
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSelectionIndex()")
            .unwrap(),
        selected
    );

    // The same line: the fold survives...
    s.set_trade_skill(Some(two_recipe_state()));
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 1);
    // ...and so does the selection, by spell id.
    s.run("ExpandTradeSkillSubClass(1)").unwrap();
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSelectionIndex()")
            .unwrap(),
        2
    );

    // A different line resets everything.
    s.run("CollapseTradeSkillSubClass(1)").unwrap();
    let mut other = two_recipe_state();
    other.line = 164; // Blacksmithing
    s.set_trade_skill(Some(other));
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 3);
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSelectionIndex()")
            .unwrap(),
        0
    );
}

/// The subclass filter as the stock menu drives it (`Blizzard_TradeSkillUI.lua:406-409`).
#[test]
fn subclass_filter_exclusive_narrows_list_but_not_vocabulary() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(state()));
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 10);
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSubClassFilter(0)")
            .unwrap(),
        1
    );

    // Exclusive to "Armor Kit" (group order index 2): its header + two recipes remain.
    s.run("SetTradeSkillSubClassFilter(2, 1, 1)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 3);
    assert_eq!(row_kind(&mut s, 1), ("Armor Kit".into(), "header".into()));
    assert_eq!(
        s.arity("GetTradeSkillSubClasses()").unwrap(),
        4,
        "the dropdown vocabulary stays full under a filter"
    );
    assert!(s
        .eval::<Option<i64>>("return GetTradeSkillSubClassFilter(0)")
        .unwrap()
        .is_none());
    assert!(s
        .eval::<Option<i64>>("return GetTradeSkillSubClassFilter(1)")
        .unwrap()
        .is_none());
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSubClassFilter(2)")
            .unwrap(),
        1
    );

    // The "All Subclasses" row's call restores everything.
    s.run("SetTradeSkillSubClassFilter(0, 1, 1)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 10);
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSubClassFilter(0)")
            .unwrap(),
        1
    );
}

/// Both filter getters read `trunc(n) - 1` as a signed index: anything at or below 0 asks about
/// the whole list (`0x4ffdcd`, `0x500018`), one past the end raises (`0x4ffe0e`, `0x50006e`), and a
/// non-number raises the usage error.
#[test]
fn filter_getters_treat_a_non_positive_index_as_all_and_raise_past_the_end() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(state()));
    s.run("SetTradeSkillSubClassFilter(2, 1, 1)").unwrap();
    for idx in ["0", "-1", "-7.5", "0.5"] {
        assert_eq!(
            s.eval::<Option<i64>>(&format!("return GetTradeSkillSubClassFilter({idx})"))
                .unwrap(),
            None,
            "a filtered list is not all shown at {idx}"
        );
    }
    s.run("SetTradeSkillSubClassFilter(0, 1, 1)").unwrap();
    for idx in ["0", "-1", "-7.5"] {
        assert_eq!(
            s.eval::<i64>(&format!("return GetTradeSkillSubClassFilter({idx})"))
                .unwrap(),
            1,
            "all shown at {idx}"
        );
        assert_eq!(
            s.eval::<i64>(&format!("return GetTradeSkillInvSlotFilter({idx})"))
                .unwrap(),
            1
        );
    }
    let raises = |s: &UiScript, call: &str, text: &str| {
        let err = s
            .eval::<String>(&format!(
                "local ok, e = pcall(function() return {call} end) return tostring(e)"
            ))
            .unwrap();
        assert!(err.contains(text), "{call}: {err}");
    };
    // The state has four groups and two present inventory types.
    raises(
        &s,
        "GetTradeSkillSubClassFilter(5)",
        "Bad sub class in GetTradeSkillSubClassFilter",
    );
    raises(
        &s,
        "GetTradeSkillInvSlotFilter(3)",
        "Bad inv type in GetTradeSkillInvSlotFilter",
    );
    raises(
        &s,
        "GetTradeSkillSubClassFilter('x')",
        "Usage: GetTradeSkillSubClassFilter(index)",
    );
    raises(
        &s,
        "GetTradeSkillInvSlotFilter()",
        "Usage: GetTradeSkillInvSlotFilter(index)",
    );
    // With no skill window ever opened the list is empty: all is shown, and index 1 is past the
    // end. A close keeps the list (`0x4fc870`), so this is a fresh VM.
    let s = UiScript::new().unwrap();
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSubClassFilter(0)")
            .unwrap(),
        1
    );
    raises(&s, "GetTradeSkillSubClassFilter(1)", "Bad sub class");
}

/// The two filter setters check their arguments in the reference's order before touching state
/// (`0x4ffc70`, `0x4ffe60`): a bad index raises, an `on` that is not a number raises, and an
/// index at or below 0 sets everything on without reading `on`.
#[test]
fn filter_setters_raise_on_a_bad_index_and_a_missing_on_off() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(state()));
    let err = |s: &UiScript, call: &str| {
        s.eval::<String>(&format!(
            "local ok, e = pcall(function() {call} end) return ok and 'ok' or tostring(e)"
        ))
        .unwrap()
    };
    // Four groups and two present inventory types: index 5 and 3 are past the end.
    assert!(err(&s, "SetTradeSkillSubClassFilter(5, 1)")
        .contains("Bad sub class in SetTradeSkillSubClassFilter"));
    assert!(err(&s, "SetTradeSkillInvSlotFilter(3, 1)")
        .contains("Bad inv slot in SetTradeSkillInvSlotFilter"));
    assert!(err(&s, "SetTradeSkillSubClassFilter(2)")
        .contains("Missing on//off parameter in SetTradeSkillSubClassFilter"));
    assert!(err(&s, "SetTradeSkillSubClassFilter(2, true)").contains("Missing on//off parameter"));
    assert!(err(&s, "SetTradeSkillInvSlotFilter(1)")
        .contains("Missing on//off parameter in SetTradeSkillInvSlotFilter"));
    assert!(err(&s, "SetTradeSkillSubClassFilter()")
        .contains("Usage: SetTradeSkillSubClassFilter(index [, on\\off, exclusive])"));
    assert!(err(&s, "SetTradeSkillInvSlotFilter(nil, 1)")
        .contains("Usage: SetTradeSkillInvSlotFilter(index [, on\\off, exclusive])"));
    // The index is checked before `on`: a bad index with no `on` is the bad-index error.
    assert!(err(&s, "SetTradeSkillSubClassFilter(9)").contains("Bad sub class"));
    // None of the raises touched the list.
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 10);

    // An index at or below 0 is "all" and reads no `on`; so is a non-numeric string (tonumber 0).
    s.run("SetTradeSkillSubClassFilter(2, 1, 1)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 3);
    for call in [
        "SetTradeSkillSubClassFilter(-3)",
        "SetTradeSkillSubClassFilter(-0.5)",
        "SetTradeSkillSubClassFilter('x')",
    ] {
        s.run("SetTradeSkillSubClassFilter(2, 1, 1)").unwrap();
        assert_eq!(err(&s, call), "ok", "{call}");
        assert_eq!(
            s.eval::<i64>("return GetNumTradeSkills()").unwrap(),
            10,
            "{call}"
        );
    }
    s.run("SetTradeSkillInvSlotFilter(1, 1, 1)").unwrap();
    assert_eq!(err(&s, "SetTradeSkillInvSlotFilter(-2)"), "ok");
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillInvSlotFilter(0)")
            .unwrap(),
        1
    );

    // A numeric `on` of 0 hides the class; a fractional one truncates to 0 as `_ftol` does.
    assert_eq!(err(&s, "SetTradeSkillSubClassFilter(2, 0.9)"), "ok");
    assert!(s
        .eval::<Option<i64>>("return GetTradeSkillSubClassFilter(2)")
        .unwrap()
        .is_none());
}

/// Stand-in slot strings named after their tokens (`0x84dd70`): `SECONDARYHANDSLOT`,
/// `INVTYPE_SHIELD` and `INVTYPE_WEAPONOFFHAND` all read "Off Hand" in enUS, so only the token
/// shows which one a bit reaches.
fn seed_slot_tokens(s: &mut UiScript) {
    s.run(
        r#"
        HEADSLOT = "<HEADSLOT>";       NECKSLOT = "<NECKSLOT>"
        SHOULDERSLOT = "<SHOULDERSLOT>"; SHIRTSLOT = "<SHIRTSLOT>"
        CHESTSLOT = "<CHESTSLOT>";     WAISTSLOT = "<WAISTSLOT>"
        LEGSSLOT = "<LEGSSLOT>";       FEETSLOT = "<FEETSLOT>"
        WRISTSLOT = "<WRISTSLOT>";     HANDSSLOT = "<HANDSSLOT>"
        FINGER0SLOT = "<FINGER0SLOT>"; FINGER1SLOT = "<FINGER1SLOT>"
        TRINKET0SLOT = "<TRINKET0SLOT>"; TRINKET1SLOT = "<TRINKET1SLOT>"
        BACKSLOT = "<BACKSLOT>";       MAINHANDSLOT = "<MAINHANDSLOT>"
        SECONDARYHANDSLOT = "<SECONDARYHANDSLOT>"; RANGEDSLOT = "<RANGEDSLOT>"
        TABARDSLOT = "<TABARDSLOT>";   BAGSLOT = "<BAGSLOT>"
        NONEQUIPSLOT = "<NONEQUIPSLOT>"
    "#,
    )
    .unwrap();
}

#[test]
fn invslot_filter_drops_recipes_and_emptied_groups() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    seed_slot_tokens(&mut s);
    let mut st = state();
    // Wind Cloak is the one Back product (16 → bit 14); everything else stays Robe/Chest.
    st.recipes
        .iter_mut()
        .find(|r| r.name == "Wind Cloak")
        .unwrap()
        .product_inv_type = 16;
    s.set_trade_skill(Some(st));

    assert_eq!(
        s.eval::<(String, String)>("return GetTradeSkillInvSlots()")
            .unwrap(),
        ("<CHESTSLOT>".to_string(), "<BACKSLOT>".to_string()),
        "ascending slot-bit order (4 before 14)"
    );
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillInvSlotFilter(0)")
            .unwrap(),
        1
    );

    // Exclusive to "Back" (list index 2): only Zephyr Cloak's header + Wind Cloak survive.
    s.run("SetTradeSkillInvSlotFilter(2, 1, 1)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 2);
    assert_eq!(
        row_kind(&mut s, 1),
        ("Zephyr Cloak".into(), "header".into())
    );
    assert_eq!(row_kind(&mut s, 2), ("Wind Cloak".into(), "medium".into()));

    s.run("SetTradeSkillInvSlotFilter(0, 1, 1)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 10);
}

/// Each slot name is a `_G` read (`0x703bf0`), so an `__index` that calls a verb runs inside
/// `GetTradeSkillInvSlots`; the Model must be free for it.
#[test]
fn inv_slot_names_are_read_with_the_model_free() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    let mut st = state();
    st.recipes
        .iter_mut()
        .find(|r| r.name == "Wind Cloak")
        .unwrap()
        .product_inv_type = 16;
    s.set_trade_skill(Some(st));
    s.run(
        r#"setmetatable(getfenv(0), { __index = function(t, k)
               if string.find(k, "SLOT$") then
                   CreateFrame("Frame"):SetWidth(10)
                   return "<" .. k .. ">"
               end
           end })"#,
    )
    .unwrap();
    assert_eq!(
        s.eval::<(String, String)>("return GetTradeSkillInvSlots()")
            .unwrap(),
        ("<CHESTSLOT>".to_string(), "<BACKSLOT>".to_string())
    );
}

/// A one-hand weapon (InventoryType 13, `0x18000`) lists both hand slots and passes either.
#[test]
fn one_hand_weapon_spans_both_hand_slots() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    seed_slot_tokens(&mut s);
    let mut st = two_recipe_state();
    st.recipes[0].product_inv_type = 13; // Bolt of Linen Cloth becomes a one-hand weapon
    s.set_trade_skill(Some(st));

    assert_eq!(
        s.eval::<(String, String, String)>("return GetTradeSkillInvSlots()")
            .unwrap(),
        (
            "<CHESTSLOT>".to_string(),
            "<MAINHANDSLOT>".to_string(),
            // Not `INVTYPE_WEAPONOFFHAND`: this dropdown is the paper-doll family.
            "<SECONDARYHANDSLOT>".to_string()
        )
    );
    // Exclusive "Off Hand" (index 3): the weapon row survives, the robe row hides.
    s.run("SetTradeSkillInvSlotFilter(3, 1, 1)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 2);
    assert_eq!(
        row_kind(&mut s, 2),
        ("Bolt of Linen Cloth".into(), "trivial".into())
    );
}

/// Each filter or fold re-sorts and signals TRADE_SKILL_UPDATE before it returns (`0x4fd710`,
/// `0x4fd730`, `0x4fd750`), its handler reading the new list.
#[test]
fn filter_and_fold_mutators_signal_the_update_in_place() {
    use crate::script::tick::heard;
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(state()));
    heard::listen(&s, &["TRADE_SKILL_UPDATE"], Some("GetNumTradeSkills()"));
    let before = s.eval::<i64>("return GetNumTradeSkills()").unwrap();

    s.run("SetTradeSkillSubClassFilter(2, 1, 1)").unwrap();
    let after_filter = s.eval::<i64>("return GetNumTradeSkills()").unwrap();
    assert!(after_filter < before);
    assert_eq!(
        heard::take(&s),
        [format!("TRADE_SKILL_UPDATE {after_filter}")]
    );

    s.run("SetTradeSkillSubClassFilter(0) SetTradeSkillInvSlotFilter(0, 1, 1)")
        .unwrap();
    assert_eq!(heard::take(&s).len(), 2);

    s.run("CollapseTradeSkillSubClass(0)").unwrap();
    let folded = s.eval::<i64>("return GetNumTradeSkills()").unwrap();
    assert_eq!(heard::take(&s), [format!("TRADE_SKILL_UPDATE {folded}")]);
    s.run("ExpandTradeSkillSubClass(0)").unwrap();
    assert_eq!(heard::take(&s), [format!("TRADE_SKILL_UPDATE {before}")]);
}

/// `DoTradeSkill` of more than one arms the repeat and signals `UPDATE_TRADESKILL_RECAST` in place
/// (`0x500307` → `0x4fd770`); one signals nothing. `CloseTradeSkill` disarms an armed repeat with
/// its own signal (`0x4fd790`) ahead of `TRADE_SKILL_CLOSE` (`0x4fc884`), which fires even with
/// nothing open.
#[test]
fn the_repeat_and_the_close_signal_in_place() {
    use crate::script::tick::heard;
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(state()));
    s.run("SelectTradeSkill(2)").unwrap();
    heard::listen(
        &s,
        &["UPDATE_TRADESKILL_RECAST", "TRADE_SKILL_CLOSE"],
        Some("GetTradeskillRepeatCount()"),
    );
    s.run("DoTradeSkill(2, 1)").unwrap();
    assert!(heard::take(&s).is_empty(), "a single craft arms nothing");
    s.run("DoTradeSkill(2, 3)").unwrap();
    assert_eq!(heard::take(&s), ["UPDATE_TRADESKILL_RECAST 3"]);
    let spell = s.take_trade_skill_dos()[0].0;

    s.run("CloseTradeSkill()").unwrap();
    assert_eq!(
        heard::take(&s),
        ["UPDATE_TRADESKILL_RECAST 1", "TRADE_SKILL_CLOSE 1"]
    );
    s.run("CloseTradeSkill()").unwrap();
    assert_eq!(heard::take(&s), ["TRADE_SKILL_CLOSE 1"], "disarmed once");
    assert_eq!(s.trade_skill_repeat(), (0, 3), "a disarm leaves the count");
    assert_eq!(s.trade_skill_spell_go(spell), None, "nothing armed");
    assert!(heard::take(&s).is_empty());
}

/// `GetTradeskillRepeatCount` (`0x500230`) answers the armed count only while the armed spell is
/// the selected recipe's and the count is above 1; every other case is 1, never 0.
#[test]
fn the_repeat_count_is_at_least_one_and_only_for_the_selected_recipe() {
    let s = UiScript::new().unwrap();
    let count = |s: &UiScript| s.eval::<i64>("return GetTradeskillRepeatCount()").unwrap();
    assert_eq!(count(&s), 1, "no book");
    let mut s = s;
    s.keep_calls();
    s.set_trade_skill(Some(state()));
    assert_eq!(count(&s), 1, "idle");
    s.run("DoTradeSkill(2, 3)").unwrap();
    assert_eq!(count(&s), 1, "armed, but no recipe selected");
    s.run("SelectTradeSkill(2)").unwrap();
    assert_eq!(count(&s), 3, "armed for the selected recipe");
}

/// The post-cast hook `0x4fd7b0`: a three-craft batch signals at 3, 2 and 1 and none at 0
/// (`0x4fd7cf`), the spell staying armed; a failed cast of the armed spell disarms with its own
/// signal (`0x6e1a55`), so the close after it is silent; another spell's GO disarms (`0x4fd7e6`).
#[test]
fn the_repeat_counts_down_on_our_casts_and_ends_silently() {
    use crate::script::tick::heard;
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(state()));
    s.run("SelectTradeSkill(2)").unwrap();
    heard::listen(
        &s,
        &["UPDATE_TRADESKILL_RECAST", "TRADE_SKILL_CLOSE"],
        Some("GetTradeskillRepeatCount()"),
    );
    s.run("DoTradeSkill(2, 3)").unwrap();
    let spell = s.take_trade_skill_dos()[0].0;
    // The hook returns the recast silently; the app sends it, then signals (`0x4fd7d7`,
    // `0x4fd7dc`).
    assert_eq!(heard::take(&s), ["UPDATE_TRADESKILL_RECAST 3"]);
    for left in [2, 1] {
        assert_eq!(s.trade_skill_spell_go(spell), Some(spell));
        assert!(heard::take(&s).is_empty(), "no signal before the recast");
        s.trade_skill_recast_sent();
        assert_eq!(
            heard::take(&s),
            [format!("UPDATE_TRADESKILL_RECAST {left}")]
        );
    }
    assert_eq!(
        s.trade_skill_spell_go(spell),
        None,
        "the last craft recasts nothing"
    );
    assert!(heard::take(&s).is_empty(), "the last craft is silent");
    assert_eq!(s.trade_skill_repeat(), (spell, 0), "still armed at 0");

    s.run("DoTradeSkill(2, 3)").unwrap();
    s.trade_skill_cast_failed(spell + 1);
    assert_eq!(
        heard::take(&s).len(),
        1,
        "another spell's failure leaves it armed"
    );
    s.trade_skill_cast_failed(spell);
    assert_eq!(heard::take(&s), ["UPDATE_TRADESKILL_RECAST 1"]);
    s.run("CloseTradeSkill()").unwrap();
    assert_eq!(
        heard::take(&s),
        ["TRADE_SKILL_CLOSE 1"],
        "the close finds nothing armed"
    );

    s.run("DoTradeSkill(2, 3)").unwrap();
    assert_eq!(s.trade_skill_spell_go(spell + 1), None);
    assert_eq!(
        heard::take(&s),
        ["UPDATE_TRADESKILL_RECAST 3", "UPDATE_TRADESKILL_RECAST 1"]
    );
}

/// Within a group the comparator (`0x4fd380`) orders by tier ascending (`0x4fd4ad`), then the
/// product's ItemLevel (`row+0x14`) descending, answering "after" when the first row's is the
/// smaller (`setl` at `0x4fd4e6`), then the name ascending (`0x4fd4d6`).
#[test]
fn same_tier_recipes_order_by_product_item_level_highest_first_before_name() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    let robe = |spell_id, name, difficulty, item_level| {
        let mut r = recipe(spell_id, name, difficulty, 1, Some((2, 1, "Cloth")));
        r.product_item_level = item_level;
        r
    };
    s.set_trade_skill(Some(TradeSkillState {
        line: 197,
        line_name: "Tailoring".into(),
        rank: 57,
        max_rank: 75,
        recipes: vec![
            robe(100, "Aaa Robe", TradeSkillDifficulty::Medium, 10),
            robe(101, "Zzz Robe", TradeSkillDifficulty::Medium, 10),
            robe(102, "Mmm Robe", TradeSkillDifficulty::Medium, 30),
            robe(103, "Low Robe", TradeSkillDifficulty::Optimal, 5),
        ],
    }));
    // The orange row first whatever its level; then Mmm (30) ahead of the two level-10 robes,
    // which fall to the name.
    let names: Vec<String> = (1..=5)
        .map(|i| {
            s.eval::<String>(&format!("local n = GetTradeSkillInfo({i}) return n"))
                .unwrap()
        })
        .collect();
    assert_eq!(
        names,
        ["Cloth", "Low Robe", "Mmm Robe", "Aaa Robe", "Zzz Robe"]
    );
}

/// The two link verbs' shapes (`0x4ff410`, `0x4ff800`).
#[test]
fn the_link_verbs_answer_the_clients_shapes() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(state()));
    // Row 2 is the first recipe, found by name since the visible order is the sorted one.
    let st = state();
    let row2 = s.eval::<String>("return (GetTradeSkillInfo(2))").unwrap();
    let r = st
        .recipes
        .iter()
        .find(|r| r.name == row2)
        .expect("row 2 is a pushed recipe");
    s.set_item_template(
        r.product_item,
        crate::script::ItemTemplateView {
            name: "Copper Chain Belt".into(),
            quality: 2,
            ..Default::default()
        },
    );
    assert_eq!(
        s.arity("GetTradeSkillItemLink(1)").unwrap(),
        0,
        "a header row answers zero values"
    );
    let link = s
        .eval::<String>("return (GetTradeSkillItemLink(2))")
        .unwrap();
    assert_eq!(
        link,
        format!(
            "|cff1eff00|Hitem:{}:0:0:0|h[Copper Chain Belt]|h|r",
            r.product_item
        )
    );
    assert!(
        s.eval::<bool>("return GetTradeSkillReagentItemLink(2, 1) == nil")
            .unwrap(),
        "an uncached reagent template is nil, and nothing is queried"
    );
    assert!(s.take_record_asks().is_empty());
    s.set_item_template(
        r.reagents[0].item,
        crate::script::ItemTemplateView {
            name: "Copper Bar".into(),
            quality: 1,
            ..Default::default()
        },
    );
    assert_eq!(
        s.eval::<String>("return GetTradeSkillReagentItemLink(2, 1)")
            .unwrap(),
        format!(
            "|cffffffff|Hitem:{}:0:0:0|h[Copper Bar]|h|r",
            r.reagents[0].item
        )
    );
    assert_eq!(
        s.arity("GetTradeSkillReagentItemLink(2, 9)").unwrap(),
        1,
        "past the reagents: still exactly one value"
    );
    assert!(
        s.eval::<bool>("return GetTradeSkillReagentItemLink(2, 9) == nil")
            .unwrap(),
        "past the reagents: that one value is nil"
    );
    let err = s
        .run("GetTradeSkillReagentItemLink(2, nil)")
        .expect_err("non-number")
        .to_string();
    assert!(
        err.contains("Usage: GetTradeReagentSkillItemLink("),
        "{err}"
    );
    assert!(s.run("GetTradeSkillItemLink('x')").is_err());
}

/// `GetTradeSkillCooldown` (`0x4fda20`) derives the seconds left at the call from the pushed
/// start and duration: the pushed state stays put while the clock runs, and the answer turns nil
/// once the cooldown is over.
#[test]
fn the_cooldown_left_is_read_off_the_clock_at_the_call() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    let mut state = two_recipe_state();
    // Started at 100 s on the GetTime clock, for an hour.
    state.recipes[0].cooldown = Some((100_000, 3_600_000, true));
    s.set_trade_skill(Some(state));
    // The row the bolt sorts to, and the robe's.
    let row = |s: &UiScript, name: &str| -> i64 {
        s.eval(&format!(
            "for i = 1, GetNumTradeSkills() do if GetTradeSkillInfo(i) == {name:?} then return i end end"
        ))
        .unwrap()
    };
    let (bolt, robe) = (row(&s, "Bolt of Linen Cloth"), row(&s, "Simple Robe"));
    let left = |s: &UiScript| -> f64 {
        s.eval(&format!("return GetTradeSkillCooldown({bolt})"))
            .unwrap()
    };
    s.set_now(160.0);
    assert_eq!(left(&s), 3540.0);
    s.set_now(160.5);
    assert_eq!(left(&s), 3539.5);
    s.set_now(3700.0);
    assert!(s
        .eval::<bool>(&format!("return GetTradeSkillCooldown({bolt}) == nil"))
        .unwrap());
    assert!(
        s.eval::<bool>(&format!("return GetTradeSkillCooldown({robe}) == nil"))
            .unwrap(),
        "a recipe not cooling down"
    );
}

/// `IsCurrentAction`'s tradeskill arm (`0x4e54fe`-`0x4e5549`): a profession opener's slot is
/// checked while its window is open, by the trade skill's line (`[0xbde040]`) or the craft's type
/// (`[0xbdcfb8]`), and not once a close, `CloseTradeSkill()` included, zeroes the marker.
#[test]
fn a_profession_openers_slot_is_current_while_its_window_is_open() {
    use crate::script::{ActionState, Profession};
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    let slot = |profession| ActionState {
        spell: Some(3908),
        profession: Some(profession),
        ..Default::default()
    };
    s.set_action_state(3, Some(slot(Profession::TradeSkill(197))));
    s.set_action_state(4, Some(slot(Profession::TradeSkill(164))));
    s.set_action_state(5, Some(slot(Profession::Craft(3))));
    let current = |s: &UiScript, action: u32| {
        s.eval::<bool>(&format!("return IsCurrentAction({action}) == 1"))
            .unwrap()
    };
    assert!(!current(&s, 3), "closed");
    s.set_trade_skill(Some(two_recipe_state()));
    assert!(current(&s, 3), "Tailoring's window, line 197");
    assert!(!current(&s, 4), "another line");
    assert!(!current(&s, 5), "no craft is open");
    s.run("CloseTradeSkill()").unwrap();
    assert!(!current(&s, 3), "the close zeroes the marker");
    s.set_craft(Some(crate::script::craft::CraftState {
        name: "Enchanting".into(),
        display_line: Some("Enchanting".into()),
        rank: 1,
        max_rank: 75,
        craft_type: 3,
        recipes: Vec::new(),
    }));
    assert!(current(&s, 5), "the craft of type 3");
    s.set_craft(None);
    assert!(!current(&s, 5));
}

/// The verbs index the whole sorted row array, the rows a fold hides after the displayed ones
/// (`0x4fd380`), each bounded by the full count `0xbde04c` (`GetTradeSkillInfo` `0x4fd861`,
/// `SelectTradeSkill` `0x4fc9b0`), and the selection index walks every row (`0x4fc9e0`): a folded
/// selection answers a position past `GetNumTradeSkills()`, which the stock Lua tests for
/// (`Blizzard_TradeSkillUI.lua:195`).
#[test]
fn a_folded_selection_answers_past_the_displayed_count() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(state()));
    s.run("SelectTradeSkill(8)").unwrap(); // Wind Cloak, Zephyr Cloak's only recipe
    s.run("CollapseTradeSkillSubClass(7)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 9);
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSelectionIndex()")
            .unwrap(),
        10,
        "the one hidden row trails the nine shown"
    );
    assert_eq!(row_kind(&mut s, 10), ("Wind Cloak".into(), "medium".into()));
    assert!(
        s.eval::<bool>("return GetTradeSkillInfo(11) == nil")
            .unwrap(),
        "past the full count"
    );
    assert_eq!(
        s.eval::<String>("return GetTradeSkillIcon(10)").unwrap(),
        "Interface\\Icons\\Spell_5"
    );
    s.run("SelectTradeSkill(2) SelectTradeSkill(10)").unwrap();
    assert_eq!(
        s.eval::<i64>("return GetTradeSkillSelectionIndex()")
            .unwrap(),
        10
    );
    s.run("DoTradeSkill(10)").unwrap();
    assert_eq!(s.take_trade_skill_dos(), vec![(5, 1)]);
}

/// The hidden rows compare equal (`0x4fd51f`), so they trail in the order the CRT sort
/// (`0x73f727`, `shortsort` for three rows) leaves them, and each mask setter re-sorts the array as
/// the last sort left it (`0x4fd710`, `0x4fd750` → `0x4fd180`). Emulated on the bytes' rules from
/// the pushed order Bolt, Robe, then the Cloth header: the build sorts Cloth, Robe, Bolt; a fold
/// leaves Cloth, Bolt, Robe; the subclass filter's re-sort Robe, Bolt, Cloth; a fold of the hidden
/// header, reached past the displayed count (`0x4fd650`), Bolt, Cloth, Robe.
#[test]
fn hidden_rows_trail_in_the_order_the_crt_sort_leaves_them() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(two_recipe_state()));
    let names = |s: &UiScript| {
        s.eval::<Vec<String>>(
            "local t = {} for i = 1, 4 do local n = GetTradeSkillInfo(i) t[i] = n or '-' end \
             return t",
        )
        .unwrap()
    };
    assert_eq!(
        names(&s),
        ["Cloth", "Simple Robe", "Bolt of Linen Cloth", "-"]
    );
    s.run("CollapseTradeSkillSubClass(1)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 1);
    assert_eq!(
        names(&s),
        ["Cloth", "Bolt of Linen Cloth", "Simple Robe", "-"]
    );
    s.run("ExpandTradeSkillSubClass(1) SetTradeSkillSubClassFilter(1, 0)")
        .unwrap();
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 0);
    assert_eq!(
        names(&s),
        ["Simple Robe", "Bolt of Linen Cloth", "Cloth", "-"]
    );
    s.run("CollapseTradeSkillSubClass(3)").unwrap();
    assert_eq!(
        names(&s),
        ["Bolt of Linen Cloth", "Cloth", "Simple Robe", "-"]
    );
    let (_, kind, _, expanded) = s
        .eval::<(String, String, i64, Option<i64>)>(
            "local n,t,a,e = GetTradeSkillInfo(2) return n,t,a,e",
        )
        .unwrap();
    assert_eq!((kind.as_str(), expanded), ("header", None));
}

/// A watcher's rebuild (`0x4fca20(0)`) counts each reagent again (`0x4fccfc`) before its update
/// (`0x4fd164`), so the handler reads the new makeable counts; a closed window builds nothing
/// (`0x4fcaee`).
#[test]
fn a_rebuild_counts_again_before_its_update() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(two_recipe_state()));
    s.run(
        "N = nil local f = CreateFrame('Frame') f:RegisterEvent('TRADE_SKILL_UPDATE') \
         f:SetScript('OnEvent', function() N = {} for i = 2, 3 do \
         local _, _, n = GetTradeSkillInfo(i) table.insert(N, n) end end)",
    )
    .unwrap();
    // A harness's refresh in the host's place: each reagent's carried count from `count`
    // (`0x622130`) and each recipe's makeable count from them (`0x4fcce0`-`0x4fcf19`).
    let recount = |t: &mut TradeSkillState, count: &dyn Fn(u32) -> u32| {
        for r in &mut t.recipes {
            for re in &mut r.reagents {
                re.have = count(re.item);
            }
            r.num_available = super::makeable(r.reagents.iter().map(|re| (re.have, re.need)));
        }
    };
    s.rebuild_trade_skill(&mut |t| recount(t, &|entry| if entry == 2589 { 7 } else { 0 }));
    assert_eq!(s.eval::<Vec<u32>>("return N").unwrap(), [3, 3]);
    s.run("N = nil").unwrap();
    s.set_trade_skill(None);
    s.rebuild_trade_skill(&mut |t| recount(t, &|_| 0));
    assert!(s.eval::<Option<Vec<u32>>>("return N").unwrap().is_none());
}

/// Each profession getter that misses an item record waits on it, one wait per call, with the
/// callback `0x4fdc30`: the icon's item (`0x4fdb90`), the product's stats (`0x4fdf77`), a reagent
/// (`0x4ff6cd`) and each totem (`0x4ffac6`). With the icons' records in flight the build holds the
/// recipes alone, in add order (`0x4fcf34`).
#[test]
fn a_getter_that_misses_a_record_waits_on_it_once_per_call() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    let mut st = two_recipe_state();
    for r in &mut st.recipes {
        r.reagents[0].name = None;
        r.icon_pending = Some(r.product_item);
        r.tools_pending = vec![5956];
    }
    let (one, two) = (st.recipes[0].product_item, st.recipes[1].product_item);
    s.set_trade_skill(Some(st));
    s.run(
        "GetTradeSkillReagentInfo(1, 1) GetTradeSkillReagentInfo(1, 1) GetTradeSkillIcon(1) \
         GetTradeSkillTools(1) GetTradeSkillItemStats(2)",
    )
    .unwrap();
    assert_eq!(
        s.take_trade_skill_item_waits(),
        [2589, 2589, one, 5956, two]
    );
    s.run("GetTradeSkillReagentInfo(3, 1) GetTradeSkillIcon(3)")
        .unwrap();
    assert!(
        s.take_trade_skill_item_waits().is_empty(),
        "past the rows, no record"
    );
}

/// While a product's record is in flight the build counts it pending (`0xbde048`, `0x4fcd58`)
/// and leaves before its sort and its update (`0x4fcf34`): a rebuild then signals nothing.
#[test]
fn a_rebuild_with_a_product_in_flight_signals_nothing() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    let mut st = two_recipe_state();
    st.recipes[1].icon_pending = Some(st.recipes[1].product_item);
    s.set_trade_skill(Some(st));
    s.run(
        "N = 0 local f = CreateFrame('Frame') f:RegisterEvent('TRADE_SKILL_UPDATE') \
         f:SetScript('OnEvent', function() N = N + 1 end)",
    )
    .unwrap();
    s.rebuild_trade_skill(&mut |_| {});
    assert_eq!(s.eval::<i64>("return N").unwrap(), 0);
    s.set_trade_skill(Some(two_recipe_state()));
    s.rebuild_trade_skill(&mut |_| {});
    assert_eq!(s.eval::<i64>("return N").unwrap(), 1);
}

/// A rebuild with flag 1 resets the subclass and fold masks first (`0x4fcae2`, `0x4fcae8`) and
/// restores the saved flags only past the pending exit (`0x4fcf3a`), so with a product in flight
/// the folds and the filters are lost.
#[test]
fn a_pending_rebuild_with_flag_1_loses_the_folds_and_filters() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(two_recipe_state()));
    s.run("CollapseTradeSkillSubClass(1) SetTradeSkillSubClassFilter(1, 0)")
        .unwrap();
    assert!(!s.model_ref().trade_skill_collapsed.is_empty());
    let mut st = two_recipe_state();
    st.recipes[0].icon_pending = Some(st.recipes[0].product_item);
    s.set_trade_skill(Some(st));
    assert!(!s.rebuild_trade_skill_with(true, &mut |_| {}));
    assert!(s.model_ref().trade_skill_collapsed.is_empty());
    assert!(s.model_ref().trade_skill_subclass_hidden.is_empty());
}

/// The cancel on leaving the world zeroes the pending count (`0x4fc8cb`), so the next landed
/// record rebuilds at once (`0x4fc8f1` → `0x4fc8fb`); the world-enter init leaves it
/// (`0x4fc750`).
#[test]
fn leaving_the_world_zeroes_the_pending_count_and_entering_it_does_not() {
    let pending_state = || {
        let mut st = two_recipe_state();
        for r in &mut st.recipes {
            r.icon_pending = Some(r.product_item);
        }
        st
    };
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(pending_state()));
    assert!(!s.trade_skill_open_build());
    s.reset_crafts_on_world_enter();
    assert!(!s.trade_skill_record_landed(), "two pending, one landed");
    s.set_trade_skill(Some(pending_state()));
    assert!(!s.trade_skill_open_build());
    s.trade_skill_cancel_waits();
    assert!(s.trade_skill_record_landed());
}

/// A host whose item cache holds every record, each answered through its live read, and that
/// keeps the calls it applies.
#[derive(Default)]
struct HoldsEveryRecord(Vec<crate::script::ScriptCall>);

impl crate::script::CallHost for HoldsEveryRecord {
    fn apply(
        &mut self,
        _: &mut UiScript,
        call: crate::script::ScriptCall,
    ) -> Option<crate::script::CallTail> {
        self.0.push(call);
        None
    }

    fn read_live(&mut self, ask: &mut crate::script::live::LiveAsk<'_>) -> bool {
        ask.answer(|q: &crate::script::ItemViewQuery| {
            Some(Some(crate::script::LiveItemView {
                view: crate::script::ItemTemplateView {
                    name: format!("Product {}", q.0),
                    // "Unique", a line whatever its string holds (`0x4fe0ba`).
                    max_count: 1,
                    ..Default::default()
                },
                ..Default::default()
            }))
        })
    }
}

/// `GetTradeSkillItemStats` reads the product's record in the item cache at the call
/// (`0x4fdf95`): one the cache holds answers its lines and asks for nothing, though the VM's copy
/// lacks it; one it lacks is asked with the callback inside the call, in flight or not.
#[test]
fn the_item_stats_getter_reads_the_cache_at_the_call_and_asks_a_miss() {
    let mut s = UiScript::new().unwrap();
    s.set_trade_skill(Some(two_recipe_state()));
    let mut host = HoldsEveryRecord::default();
    let lines: i64 = s
        .hosted(&mut host, |s| {
            s.eval("return table.getn({ GetTradeSkillItemStats(2) })")
        })
        .unwrap();
    assert!(lines > 0, "the record the cache holds answers its lines");
    assert!(
        !host
            .0
            .iter()
            .any(|c| matches!(c, crate::script::ScriptCall::RecordAsk(_))),
        "nothing asked: {:?}",
        host.0
    );
    s.keep_calls();
    s.run("GetTradeSkillItemStats(2) GetTradeSkillItemStats(3)")
        .unwrap();
    assert_eq!(
        s.take_trade_skill_item_waits().len(),
        2,
        "a miss of the copy with no host asks each call's lookup"
    );
}

/// The world-enter init (`0x4fc750`) zeroes the row and header counts and keeps the open line
/// (`[0xbde040]`): the line still answers, the list is empty, a push builds nothing, and only a
/// rebuild (`0x4fca20`) fills it again, with its `TRADE_SKILL_UPDATE` (`0x4fd164`).
#[test]
fn the_world_enter_init_empties_the_list_until_a_rebuild() {
    use crate::script::tick::heard;
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(two_recipe_state()));
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 3);
    s.reset_crafts_on_world_enter();
    heard::listen(&s, &["TRADE_SKILL_UPDATE"], Some("GetNumTradeSkills()"));
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 0);
    assert_eq!(
        s.eval::<String>("return (GetTradeSkillLine())").unwrap(),
        "Tailoring"
    );
    assert_eq!(s.model_ref().open_professions().trade_skill, Some(197));
    let mut more = two_recipe_state();
    more.recipes[0].num_available = 4;
    s.set_trade_skill(Some(more));
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 0);
    assert!(
        heard::take(&s).is_empty(),
        "the init and the push signal nothing"
    );
    s.rebuild_trade_skill(&mut |_| {});
    assert_eq!(heard::take(&s), ["TRADE_SKILL_UPDATE 3"]);
}

/// A push whose product record is in flight leaves the displayed count as the last sort left it
/// (`0x4fcd58`) while the array holds only the new recipes: a line of six opened before a line of
/// two keeps a count of ten over two rows. `GetFirstTradeSkill` scans the displayed rows that
/// exist and answers, where slicing by the stale count panicked.
#[test]
fn first_trade_skill_survives_a_shown_count_past_the_array() {
    let mut s = UiScript::new().unwrap();
    s.keep_calls();
    s.set_trade_skill(Some(state()));
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 10);

    let mut survival = two_recipe_state();
    survival.line = 142; // Survival
    survival.recipes[0].icon_pending = Some(4_357);
    s.set_trade_skill(Some(survival));
    assert_eq!(
        s.eval::<i64>("return GetNumTradeSkills()").unwrap(),
        10,
        "the displayed count is the last sort's"
    );
    assert_eq!(s.eval::<i64>("return GetFirstTradeSkill()").unwrap(), 1);
}
