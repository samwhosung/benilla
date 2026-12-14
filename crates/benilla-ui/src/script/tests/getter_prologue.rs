//! The getters that open with the member prologue themselves ([`crate::script::object::getter`]):
//! each raises the prologue's three lines, in order, as the guarded methods do, and reads the
//! frame it was handed.

use super::common::script;

/// The error text `chunk` raises.
fn err(s: &crate::script::UiScript, chunk: &str) -> String {
    s.run(chunk).expect_err(chunk).to_string()
}

const NON_TABLE: &str = "Attempt to find 'this' in non-table object (used '.' instead of ':' ?)";
const NO_OBJECT: &str = "Attempt to find 'this' in non-framescript object";
const WRONG_TYPE: &str = "Wrong object type for member function";

/// Each getter, taken off a widget of its class: a receiver that is no table, a table with no
/// object, and an object of the wrong class each raise their own line; the class's own widget
/// answers.
#[test]
fn a_getter_raises_the_member_prologue_lines() {
    let s = script();
    s.run(
        r#"
        F = CreateFrame("Frame")
        SB = CreateFrame("StatusBar") SB:SetMinMaxValues(0, 10) SB:SetValue(4)
        SL = CreateFrame("Slider") SL:SetMinMaxValues(0, 10) SL:SetValue(6)
        SF = CreateFrame("ScrollFrame")
        SMF = CreateFrame("ScrollingMessageFrame")
        T = F:CreateTexture()
        "#,
    )
    .unwrap();
    let getters = [
        ("F", "IsShown"),
        ("F", "IsVisible"),
        ("F", "GetID"),
        ("F", "GetFrameStrata"),
        ("F", "GetFrameLevel"),
        ("F", "GetScale"),
        ("F", "GetAlpha"),
        ("F", "GetEffectiveScale"),
        ("F", "IsMouseEnabled"),
        ("F", "IsKeyboardEnabled"),
        ("SB", "GetValue"),
        ("SB", "GetMinMaxValues"),
        ("SL", "GetValue"),
        ("SL", "GetMinMaxValues"),
        ("SF", "GetVerticalScroll"),
        ("SF", "GetVerticalScrollRange"),
        ("SF", "GetHorizontalScroll"),
        ("SF", "GetHorizontalScrollRange"),
        ("SMF", "AtTop"),
        ("SMF", "AtBottom"),
        ("SMF", "GetCurrentLine"),
        ("SMF", "GetCurrentScroll"),
    ];
    for (owner, name) in getters {
        let m = format!("{owner}.{name}");
        assert!(err(&s, &format!("{m}(5)")).ends_with(NON_TABLE), "{m}");
        assert!(err(&s, &format!("{m}()")).ends_with(NON_TABLE), "{m}");
        assert!(err(&s, &format!("{m}({{}})")).ends_with(NO_OBJECT), "{m}");
        // A texture is no frame; a plain frame is no StatusBar, Slider, ...
        assert!(err(&s, &format!("{m}(T)")).ends_with(WRONG_TYPE), "{m}");
        if owner != "F" {
            assert!(err(&s, &format!("{m}(F)")).ends_with(WRONG_TYPE), "{m}");
        }
        s.run(&format!("{m}({owner})"))
            .unwrap_or_else(|e| panic!("{m}: {e}"));
    }
    s.run(
        r#"
        assert(F:IsShown() == 1 and F:GetAlpha() == 1 and F:GetScale() == 1)
        assert(SB:GetValue() == 4)
        local lo, hi = SB:GetMinMaxValues() assert(lo == 0 and hi == 10)
        assert(SL:GetValue() == 6)
        "#,
    )
    .unwrap();
}

/// `IsObjectType` reads its argument through `lua_tostring`, lossily: a name that is no UTF-8
/// names no type and answers nil, not an error.
#[test]
fn is_object_type_answers_nil_for_a_name_that_is_no_utf8() {
    let s = script();
    s.run(r#"F = CreateFrame("Frame") T = F:CreateTexture()"#)
        .unwrap();
    s.run(
        r#"
        assert(F:IsObjectType("\255") == nil)
        assert(F:IsObjectType("Frame\255") == nil)
        assert(T:IsObjectType("\255") == nil)
        assert(F:IsObjectType("frame") == 1)
        "#,
    )
    .unwrap();
}
