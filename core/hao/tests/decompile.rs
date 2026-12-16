//! Pseudo-C# from the sample assembly's `Decomp` methods.

mod common;

use hao::{
    dotnet::{
        csharp::{to_spanned, CSharpOptions, SpanKind, SpanTarget},
        il::MemberToken,
    },
    Module,
};

fn decompiled(module: &Module, method: &str) -> String {
    let ty = module.find_type(("Sample", "Decomp")).unwrap();
    let m = ty.get().find_method(method).unwrap();
    let text = m.decompile().unwrap().text;
    println!("{text}");
    text
}

fn assert_has(text: &str, expected: &[&str]) {
    for e in expected {
        assert!(text.contains(e), "missing {e:?} in\n{text}");
    }
}

#[test]
fn arithmetic_and_conditions() {
    let module = Module::from_bytes(&sample!().bytes).unwrap();
    let text = decompiled(&module, "Arith");
    assert_has(
        &text,
        &[
            "public static int Arith(int a, int b)",
            "return (a + b) * (a - b) / 2 % 7;",
        ],
    );
    let text = decompiled(&module, "Grade");
    assert_has(
        &text,
        &[
            "if (score >= 90)",
            "return \"A\";",
            "if (score >= 80)",
            "return \"F\";",
        ],
    );
    assert!(!text.contains("goto"), "{text}");
    assert_has(
        &decompiled(&module, "Both"),
        &["return s != null && s.Length > n;"],
    );
    assert_has(&decompiled(&module, "Pick"), &["return c ? 10 : 20;"]);
}

#[test]
fn loops() {
    let module = Module::from_bytes(&sample!().bytes).unwrap();
    assert_has(
        &decompiled(&module, "SumTo"),
        &["for (int i = 0; i < n; i++)", "num += i;", "return num;"],
    );
    assert_has(
        &decompiled(&module, "CountDown"),
        &["while (n > 0)", "n -= 2;", "num++;"],
    );
    assert_has(
        &decompiled(&module, "Digits"),
        &["do", "n /= 10;", "while (n != 0);"],
    );
    assert_has(
        &decompiled(&module, "SumArray"),
        &["foreach (int num2 in values)", "num += num2;"],
    );
    assert_has(
        &decompiled(&module, "Largest"),
        &["foreach (T item in items)", "if (item.CompareTo(val) > 0)"],
    );
}

#[test]
fn switch_try_and_using() {
    let module = Module::from_bytes(&sample!().bytes).unwrap();
    assert_has(
        &decompiled(&module, "DayName"),
        &[
            "switch (day)",
            "case 0:",
            "return \"Sun\";",
            "case 3:",
            "default:",
            "return \"?\";",
        ],
    );
    assert_has(
        &decompiled(&module, "Parse"),
        &[
            "try",
            "return int.Parse(text);",
            "catch (FormatException)",
            "return -1;",
            "finally",
            "Console.WriteLine(\"parsed \" + text);",
        ],
    );
    assert_has(
        &decompiled(&module, "ReadFirst"),
        &[
            "using (StreamReader streamReader = new StreamReader(path))",
            "return streamReader.ReadLine();",
        ],
    );
}

#[test]
fn members_and_calls() {
    let module = Module::from_bytes(&sample!().bytes).unwrap();
    assert_has(
        &decompiled(&module, "Greet"),
        &["return \"Hello, \" + name + \" from \" + place;"],
    );
    assert_has(
        &decompiled(&module, "Add"),
        &[
            "Total += amount;",
            "if (Changed != null)",
            "Changed.Invoke(this, EventArgs.Empty);",
        ],
    );
    assert_has(&decompiled(&module, "get_Total"), &["return total;"]);
    assert_has(&decompiled(&module, "set_Total"), &["total = value;"]);
    assert_has(
        &decompiled(&module, "Calls"),
        &["d.Add(1);", "return Math.Max(d.Total, Arith(3, 4));"],
    );
}

#[test]
fn spans_point_at_members() {
    let module = Module::from_bytes(&sample!().bytes).unwrap();
    let ty = module.find_type(("Sample", "Decomp")).unwrap();
    let calls = ty.get().find_method("Calls").unwrap();
    let out = calls.decompile().unwrap();
    let span = |text: &str| {
        out.spans
            .iter()
            .find(|s| &out.text[s.range.clone()] == text)
            .unwrap_or_else(|| panic!("no span {text:?} in {:#?}", out.spans))
    };
    let add = span("Add");
    assert_eq!(add.kind, SpanKind::Method);
    let Some(SpanTarget::Member(MemberToken::Method(m))) = &add.target else {
        panic!("{add:?}")
    };
    assert_eq!(m.get().name, "Add");
    assert_eq!(span("Math").kind, SpanKind::Type);
    assert_eq!(span("Total").kind, SpanKind::Property);
    assert_eq!(span("return").kind, SpanKind::Keyword);
    assert_eq!(span("1").kind, SpanKind::Number);
    assert_eq!(span("d").kind, SpanKind::Param);
    // The method's own name points at it.
    let own = span("Calls");
    assert!(matches!(&own.target, Some(SpanTarget::Member(MemberToken::Method(m))) if *m == calls));
    // Statements map back to IL.
    assert!(!out.statements.is_empty());
    for s in &out.spans {
        assert!(s.range.end <= out.text.len());
    }
}

#[test]
fn whole_types_with_bodies() {
    let module = Module::from_bytes(&sample!().bytes).unwrap();
    let ty = module.find_type(("Sample", "Decomp")).unwrap();
    let bodies = CSharpOptions {
        bodies: true,
        ..Default::default()
    };
    let text = ty.get().to_csharp_with(bodies.clone());
    assert_has(
        &text,
        &[
            "public class Decomp",
            "public static int Arith(int a, int b)\n    {",
            "return (a + b) * (a - b) / 2 % 7;",
        ],
    );
    // Declarations alone stay as they were.
    assert!(ty
        .get()
        .to_csharp_with(CSharpOptions::default())
        .contains("public static int Arith(int a, int b);"));
    let spanned = to_spanned(&*ty.get(), bodies.clone());
    assert_eq!(spanned.text, text);
    // Every method of the sample decompiles.
    let all = module.to_csharp_with(bodies);
    assert!(all.contains("namespace Sample"));
    assert_eq!(all.matches("could not decompile").count(), 0, "{all}");
}

#[test]
fn compact_braces() {
    let module = Module::from_bytes(&sample!().bytes).unwrap();
    let ty = module.find_type(("Sample", "Decomp")).unwrap();
    let compact = CSharpOptions {
        bodies: true,
        compact: true,
        ..Default::default()
    };
    let text = ty.get().to_csharp_with(compact.clone());
    println!("{text}");
    assert_has(
        &text,
        &[
            "public class Decomp {",
            "public static int Arith(int a, int b) {",
            "if (score >= 90) {",
            "} catch (FormatException) {",
            "} finally {",
        ],
    );
    assert!(!text.contains("\n{"), "a brace on its own line:\n{text}");
    // Spans line up with the compact text too.
    assert_eq!(to_spanned(&*ty.get(), compact.clone()).text, text);
    // One method on its own, compact.
    let grade = ty.get().find_method("Grade").unwrap();
    let one = grade.decompile_with(compact).unwrap().text;
    assert!(one.contains("if (score >= 90) {"), "{one}");
}
