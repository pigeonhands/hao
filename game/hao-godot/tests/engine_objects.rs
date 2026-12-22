//! Engine wrappers whose results are objects, against a stand-in `GodotSharp`
//! with the real one's type and method names.

use hao::dotnet::md::streams::tables_stream::MethodImplFlags;
use hao::prelude::well_known::{ObjectMethod, SystemType};
use hao::prelude::*;
use hao_godot::engine::{image, node, string_name};
use hao_runtime::Runtime;

/// ```csharp
/// namespace Godot;
/// public class StringName { public string text; public override string ToString() => text; }
/// public class Node { public StringName name; public StringName get_Name() => name; }
/// public class Image {
///     public byte[] data; public int width, height, format;
///     public int Decompress() => 0;
///     public void Convert(int format) { this.format = format; }
///     public byte[] GetData() => data;
///     public int GetFormat() => format;
///     public int GetWidth() => width;
///     public int GetHeight() => height;
///     public bool IsEmpty() => data == null;
/// }
/// public static class RenderingServer { public static Image Texture2DGet(long rid) => Probe.image; }
/// public static class Probe {
///     public static Node node; public static Image image;
///     // A node named "Player", or one with no name.
///     public static object MakeNode(bool named);
///     // A 2x2 image in format 3 whose bytes count up from 0.
///     public static object MakeImage();
/// }
/// ```
fn stand_in() -> Vec<u8> {
    let mut module = Module::new(
        "GodotSharp",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let object = module.corlib_type(SystemType::Object).unwrap();
    let byte = module.corlib_type(SystemType::Byte).unwrap();
    let object_ctor = module.import_well_known_method(ObjectMethod::Ctor).unwrap();
    let bytes = TypeSig::SzArray(Box::new(TypeSig::BYTE));

    let class = |module: &mut Module, name: &str| {
        let class = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Godot",
            name,
            Some(object.clone()),
        ));
        let mut ctor =
            Method::public_static(".ctor", MethodSig::new_instance(TypeSig::VOID, vec![]))
                .with_body(Emitter::build(|e| {
                    e.ldarg(0).call(object_ctor.clone()).ret();
                }));
        ctor.flags.remove(MethodFlags::Static);
        ctor.flags |= MethodFlags::SpecialName | MethodFlags::RTSpecialName;
        let ctor = class.add_method(ctor);
        (class, ctor)
    };
    let field = |class: &Entry<TypeDef>, name: &str, signature: TypeSig| {
        class.add_field(Field::new(
            FieldFlags::Public,
            name,
            FieldSig::new(signature),
        ))
    };
    let instance =
        |class: &Entry<TypeDef>, name: &str, signature: MethodSig, flags: MethodFlags, body| {
            let mut method = Method::public_static(name, signature).with_body(body);
            method.flags.remove(MethodFlags::Static);
            method.flags |= flags;
            method.impl_flags |= MethodImplFlags::NoInlining;
            class.add_method(method)
        };
    let getter = |class: &Entry<TypeDef>, name: &str, value: &Entry<Field>, ty: TypeSig| {
        let value = value.clone();
        instance(
            class,
            name,
            MethodSig::new_instance(ty, vec![]),
            MethodFlags::empty(),
            Emitter::build(|e| {
                e.ldarg(0).ldfld(value).ret();
            }),
        )
    };

    let (string_name, string_name_ctor) = class(&mut module, "StringName");
    let string_name_sig = TypeSig::Class(TypeDefOrRef::TypeDef(string_name.clone()));
    let text = field(&string_name, "text", TypeSig::STRING);
    let to_string_text = text.clone();
    instance(
        &string_name,
        "ToString",
        MethodSig::new_instance(TypeSig::STRING, vec![]),
        MethodFlags::Virtual | MethodFlags::HideBySig,
        Emitter::build(|e| {
            e.ldarg(0).ldfld(to_string_text).ret();
        }),
    );

    let (node, node_ctor) = class(&mut module, "Node");
    let node_sig = TypeSig::Class(TypeDefOrRef::TypeDef(node.clone()));
    let name = field(&node, "name", string_name_sig.clone());
    getter(&node, "get_Name", &name, string_name_sig);

    let (image, image_ctor) = class(&mut module, "Image");
    let image_sig = TypeSig::Class(TypeDefOrRef::TypeDef(image.clone()));
    let data = field(&image, "data", bytes.clone());
    let width = field(&image, "width", TypeSig::INT32);
    let height = field(&image, "height", TypeSig::INT32);
    let format = field(&image, "format", TypeSig::INT32);
    instance(
        &image,
        "Decompress",
        MethodSig::new_instance(TypeSig::INT32, vec![]),
        MethodFlags::empty(),
        Emitter::build(|e| {
            e.ldc_i4(0).ret();
        }),
    );
    let convert_format = format.clone();
    instance(
        &image,
        "Convert",
        MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::INT32]),
        MethodFlags::empty(),
        Emitter::build(|e| {
            e.ldarg(0).ldarg(1).stfld(convert_format).ret();
        }),
    );
    getter(&image, "GetData", &data, bytes);
    getter(&image, "GetFormat", &format, TypeSig::INT32);
    getter(&image, "GetWidth", &width, TypeSig::INT32);
    getter(&image, "GetHeight", &height, TypeSig::INT32);
    let empty_data = data.clone();
    instance(
        &image,
        "IsEmpty",
        MethodSig::new_instance(TypeSig::BOOL, vec![]),
        MethodFlags::empty(),
        Emitter::build(|e| {
            e.ldarg(0).ldfld(empty_data).ldnull().op(OpCode::Ceq).ret();
        }),
    );

    let probe = module.add_static_class("Godot", "Probe").unwrap();
    let static_field = |name: &str, signature: TypeSig| {
        probe.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            name,
            FieldSig::new(signature),
        ))
    };
    let kept_node = static_field("node", node_sig);
    let kept_image = static_field("image", image_sig.clone());
    probe.add_method(
        Method::public_static(
            "MakeNode",
            MethodSig::new_static(TypeSig::OBJECT, vec![TypeSig::BOOL]),
        )
        .with_body(Emitter::build(|e| {
            let unnamed = e.label();
            e.newobj(node_ctor).stsfld(kept_node.clone());
            e.ldarg(0).branch(OpCode::Brfalse, unnamed);
            e.ldsfld(kept_node.clone()).newobj(string_name_ctor);
            e.op(OpCode::Dup).ldstr("Player").stfld(text);
            e.stfld(name);
            e.mark(unnamed);
            e.ldsfld(kept_node).ret();
        })),
    );
    probe.add_method(
        Method::public_static("MakeImage", MethodSig::new_static(TypeSig::OBJECT, vec![]))
            .with_body(Emitter::build(|e| {
                e.newobj(image_ctor).stsfld(kept_image.clone());
                e.ldsfld(kept_image.clone()).ldc_i4(2).stfld(width);
                e.ldsfld(kept_image.clone()).ldc_i4(2).stfld(height);
                e.ldsfld(kept_image.clone()).ldc_i4(3).stfld(format);
                e.ldsfld(kept_image.clone()).ldc_i4(16).newarr(byte);
                for index in 0..16 {
                    e.op(OpCode::Dup)
                        .ldc_i4(index)
                        .ldc_i4(index)
                        .op(OpCode::Stelem_I1);
                }
                e.stfld(data);
                e.ldsfld(kept_image.clone()).ret();
            })),
    );

    let rendering_server = module.add_static_class("Godot", "RenderingServer").unwrap();
    rendering_server.add_method(
        Method::public_static(
            "Texture2DGet",
            MethodSig::new_static(image_sig, vec![TypeSig::INT64]),
        )
        .with_body(Emitter::build(|e| {
            e.ldsfld(kept_image).ret();
        })),
    );
    module.write().unwrap()
}

// One test: the bindings resolve against whichever `GodotSharp` loads first.
#[test]
fn object_results_are_read_inside_managed_code() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = Runtime::coreclr().unwrap();
    runtime
        .load_assembly_bytes("GodotSharp", &stand_in())
        .unwrap();
    let probe = |method: &str, arguments: &[u64]| -> usize {
        let entry = runtime
            .method_pointer("GodotSharp", "Godot.Probe", method)
            .unwrap() as usize;
        // SAFETY: the probe's statics, called with their own arguments. The
        // object each returns stays in a static field, and nothing allocates
        // between here and its use.
        unsafe { runtime.invoke(entry, arguments) }.unwrap() as usize
    };

    let named = probe("MakeNode", &[1]);
    assert_eq!(
        node::get_name_string(&runtime, named).unwrap().as_deref(),
        Some("Player")
    );
    let name = node::get_name(&runtime, named).unwrap() as usize;
    assert_eq!(
        string_name::to_string(&runtime, name).unwrap().as_deref(),
        Some("Player")
    );
    let unnamed = probe("MakeNode", &[0]);
    assert_eq!(node::get_name_string(&runtime, unnamed).unwrap(), None);
    assert_eq!(node::get_name_string(&runtime, 0).unwrap(), None);

    let picture = probe("MakeImage", &[]);
    assert_eq!(image::get_width(&runtime, picture).unwrap(), 2);
    assert_eq!(image::get_height(&runtime, picture).unwrap(), 2);
    assert_eq!(image::get_format(&runtime, picture).unwrap(), 3);
    assert!(!image::is_empty(&runtime, picture).unwrap());
    assert!(!image::get_data(&runtime, picture).unwrap().is_null());
    // `Convert` returns nothing: whatever is left in the return register is
    // not an error code.
    image::convert(&runtime, picture, image::format::RGBA8).unwrap();
    assert_eq!(
        image::get_format(&runtime, picture).unwrap(),
        image::format::RGBA8
    );

    let counting: Vec<u8> = (0..16).collect();
    let picture = probe("MakeImage", &[]);
    assert_eq!(
        image::extract_rgba(&runtime, picture).unwrap(),
        (2, 2, counting.clone())
    );
    assert_eq!(
        image::extract_rgba_compound(&runtime, 7).unwrap(),
        (2, 2, counting)
    );
    assert!(image::extract_rgba(&runtime, 0).is_err());
}
