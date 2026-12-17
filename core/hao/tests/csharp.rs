mod common;

use hao::{
    dotnet::csharp::{CSharpOptions, WriteCSharp},
    Module,
};

#[test]
fn declarations() {
    let module = Module::from_bytes(&sample!().bytes).unwrap();
    let source = module.to_csharp();
    for expected in [
        "public enum Colour : byte",
        "    Blue = 4,",
        "public readonly struct Point",
        "public abstract class Shape : IShape",
        "public class Box<T> where T : IComparable<T>",
        "public event EventHandler Changed;",
        "public TOut Map<TOut>(Func<T, TOut> f);",
        "public class Nested\n",
        "public static extern int GetPid();",
        "public const string Greeting = \"Hello from hao\";",
        "public static ref int First(int[] arr);",
        "public static int[,] Grid();",
        "public override double Area();",
    ] {
        assert!(
            source.contains(expected),
            "missing {:?} in\n{}",
            expected,
            source
        );
    }
}

#[test]
fn display_adapter_and_il() {
    let module = Module::from_bytes(&sample!().bytes).unwrap();
    let calc = module.find_type(("Sample", "Calc")).unwrap();
    let add = calc.get().find_method("Add").unwrap();
    assert_eq!(
        add.csharp().to_string(),
        "public static int Add(int a, int b);\n"
    );

    let source = module.to_csharp_with(CSharpOptions {
        il_bodies: true,
        ..Default::default()
    });
    assert!(source.contains("// IL_0002: add"));
    assert!(
        source.contains("// IL_0001: ldstr \"Hello from hao\"")
            || source.contains("ldstr \"Hello from hao\"")
    );
    assert!(source.contains("finally handler"));
}

#[test]
#[ignore]
fn write_corlib() {
    let dir = hao::resolver::PathAssemblyResolver::find_framework_dir().unwrap();
    let module = Module::from_path_no_resolve(dir.join("System.Private.CoreLib.dll")).unwrap();
    let source = module.to_csharp_with(CSharpOptions {
        il_bodies: true,
        ..Default::default()
    });
    assert!(source.contains("public abstract class Enum"));
}

/// An attribute applied with constructor arguments renders them — `[MyAttr(1, 2)]`
/// — rather than just the bare name.
#[test]
fn renders_positional_attribute_arguments() {
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let attribute = module.corlib_type(SystemType::Attribute).unwrap();
    let my_attr = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "App",
        "MyAttr",
        Some(attribute),
    ));
    let ctor = my_attr.add_method(Method::new_ctor(vec![TypeSig::INT32, TypeSig::INT32]));

    let object = module.corlib_type(SystemType::Object).unwrap();
    let widget = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "App",
        "Widget",
        Some(object),
    ));
    let value = CustomAttributeValue::default().arg(1).arg(2);
    widget
        .get_mut()
        .add_attribute(CustomAttribute::new(CustomAttributeCtor::Method(ctor), &value).unwrap());

    let source = module.to_csharp();
    assert!(
        source.contains("[MyAttr(1, 2)]"),
        "missing [MyAttr(1, 2)] in\n{source}"
    );
}

/// String and named (field/property) arguments render as C# literals too —
/// `[MyAttr("x", Bar = 3)]` — and a parameterless attribute stays `[MyAttr]`.
#[test]
fn renders_named_and_string_attribute_arguments() {
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let attribute = module.corlib_type(SystemType::Attribute).unwrap();
    let my_attr = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "App",
        "MyAttr",
        Some(attribute.clone()),
    ));
    let with_args = my_attr.add_method(Method::new_ctor(vec![TypeSig::STRING]));
    let parameterless = my_attr.add_method(Method::new_ctor(vec![]));

    let object = module.corlib_type(SystemType::Object).unwrap();
    let widget = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "App",
        "Widget",
        Some(object),
    ));
    let gadget = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "App",
        "Gadget",
        Some(attribute),
    ));

    let value = CustomAttributeValue::default().arg("x").property("Bar", 3);
    widget.get_mut().add_attribute(
        CustomAttribute::new(CustomAttributeCtor::Method(with_args), &value).unwrap(),
    );
    gadget
        .get_mut()
        .add_attribute(CustomAttribute::without_arguments(
            CustomAttributeCtor::Method(parameterless),
        ));

    let source = module.to_csharp();
    assert!(
        source.contains(r#"[MyAttr("x", Bar = 3)]"#),
        "missing named/string args in\n{source}"
    );
    assert!(
        source.contains("[MyAttr]\n"),
        "parameterless attribute should stay bare in\n{source}"
    );
}
