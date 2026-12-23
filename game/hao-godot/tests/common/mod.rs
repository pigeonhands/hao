//! A stand-in `GodotSharp` with the real one's type and method names, for the
//! tests that call engine objects.
//!
//! Every method first runs a compacting collection, with garbage in front of
//! what was allocated last: an object whose address is held across a call has
//! moved by the time the call returns. A method of a freed object throws what
//! the real one's do.

#![allow(dead_code, reason = "each test binary uses the part of this it needs")]

use hao::dotnet::md::streams::tables_stream::MethodImplFlags;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_runtime::{
    HandleCallArgument, HandleCallResult, HandleCallResultKind, ObjectHandle, Runtime,
};

/// The name of the exception a freed object's methods throw.
pub const DISPOSED: &str = "System.ObjectDisposedException";

/// ```csharp
/// namespace Godot;
/// public class GodotObject {
///     public bool freed; public string engineClass;
///     public static void Use(GodotObject self) {
///         if (self.freed) throw new ObjectDisposedException(self.engineClass);
///         Probe.Churn();
///     }
///     public bool IsClass(string name) { Use(this); return engineClass == name; }
/// }
/// public class StringName { public string text; public override string ToString() { Probe.Churn(); return text; } }
/// public class Node : GodotObject {
///     public string name; public Node parent; public Node[] children;
///     public StringName get_Name() { Use(this); return new StringName { text = name }; }
///     public Node GetParent() { Use(this); return parent; }
///     public int GetChildCount(bool includeInternal) { Use(this); return children.Length; }
///     public Node GetChild(int index, bool includeInternal) {
///         Use(this); return (uint)index < (uint)children.Length ? children[index] : null;
///     }
/// }
/// public class SceneTree : GodotObject {
///     public Node root, currentScene;
///     public Node GetRoot() { Use(this); return root; }
///     public Node get_CurrentScene() { Use(this); return currentScene; }
/// }
/// public static class Engine { public static GodotObject GetMainLoop() { Probe.Churn(); return Probe.mainLoop; } }
/// public struct Rid { public ulong id; }
/// public struct Rect2 { public float x, y, width, height; }
/// public class Resource : GodotObject { public ulong rid; public Rid GetRid() { Use(this); return new Rid { id = rid }; } }
/// public class Texture2D : Resource { }
/// public class AtlasTexture : Texture2D {
///     public Texture2D atlas; public Rect2 region;
///     public Texture2D get_Atlas() { Use(this); return atlas; }
///     public Rect2 get_Region() { Use(this); return region; }
/// }
/// public class Image {
///     public byte[] data; public int format; public bool stuck;
///     public int Decompress() { Probe.Churn(); return 31; }
///     public void Convert(int format) { Probe.Churn(); if (!stuck) this.format = format; }
///     public byte[] GetData() { Probe.Churn(); return data; }
///     public int GetFormat() { Probe.Churn(); return format; }
///     public int GetWidth() { Probe.Churn(); return 8; }
///     public int GetHeight() { Probe.Churn(); return 4; }
///     public bool IsEmpty() => data == null;
/// }
/// public static class RenderingServer {
///     // Null for 0. Otherwise 8 x 4 pixels, [x, y, rid, 255] each, of which 200 can't be
///     // converted to RGBA8 and 201 has 16 bytes of mipmaps after them.
///     public static Image Texture2DGet(ulong rid);
/// }
/// public static class Probe {
///     public static GodotObject mainLoop; public static int readbacks;
///     public static void Churn();
///     public static void Free(GodotObject self) { self.freed = true; }
///     // A tree whose root has the children "Main", which is the current scene, and "Other".
///     public static object MakeTree();
///     public static void SetMainLoop(GodotObject loop) { mainLoop = loop; }
///     public static object MakeObject(string engineClass);
///     public static object MakeTexture(ulong rid);
///     public static object MakeAtlas(Texture2D atlas, float x, float y, float width, float height);
///     public static int Readbacks() => readbacks;
///     [NoInlining] public static long Frame(long x) => x / 7 * 7 + x % 7 + 9;   // long enough to patch
/// }
/// ```
pub fn stand_in() -> Vec<u8> {
    let mut module = Module::new(
        "GodotSharp",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let object = module.corlib_type(SystemType::Object).unwrap();
    let value_type = module.corlib_type(SystemType::ValueType).unwrap();
    let byte = module.corlib_type(SystemType::Byte).unwrap();
    let collection_mode = module.corlib_type(SystemType::GCCollectionMode).unwrap();
    let new_object = module
        .import_corlib_method(
            SystemType::Object,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();
    let collect = module
        .import_corlib_method(
            SystemType::GC,
            "Collect",
            MethodSig::new_static(
                TypeSig::VOID,
                vec![
                    TypeSig::INT32,
                    TypeSig::ValueType(collection_mode),
                    TypeSig::BOOL,
                    TypeSig::BOOL,
                ],
            ),
        )
        .unwrap();
    let new_disposed = module
        .import_corlib_method(
            DISPOSED,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::STRING]),
        )
        .unwrap();
    let same_text = module
        .import_corlib_method(
            SystemType::String,
            "op_Equality",
            MethodSig::new_static(TypeSig::BOOL, vec![TypeSig::STRING, TypeSig::STRING]),
        )
        .unwrap();

    let class_of = |ty: &Entry<TypeDef>| TypeSig::Class(TypeDefOrRef::TypeDef(ty.clone()));
    let field = |ty: &Entry<TypeDef>, name: &str, signature: TypeSig| {
        ty.add_field(Field::new(
            FieldFlags::Public,
            name,
            FieldSig::new(signature),
        ))
    };
    let static_field = |ty: &Entry<TypeDef>, name: &str, signature: TypeSig| {
        ty.add_field(Field::public_static(name, FieldSig::new(signature)))
    };
    let fixed = |ty: &Entry<TypeDef>,
                 name: &str,
                 returns: TypeSig,
                 params: Vec<TypeSig>,
                 body: &dyn Fn(&mut Emitter)| {
        ty.add_method(
            Method::public_static(name, MethodSig::new_static(returns, params))
                .with_body(Emitter::build(|e| body(e))),
        )
    };
    let instance = |ty: &Entry<TypeDef>,
                    name: &str,
                    returns: TypeSig,
                    params: Vec<TypeSig>,
                    body: &dyn Fn(&mut Emitter)| {
        let mut method = Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            name,
            MethodSig::new_instance(returns, params),
        )
        .with_body(Emitter::build(|e| body(e)));
        if name == "ToString" {
            method.flags |= MethodFlags::Virtual;
        }
        method.impl_flags |= MethodImplFlags::NoInlining;
        ty.add_method(method)
    };
    let class = |module: &mut Module, name: &str, base: TypeDefOrRef| {
        let ty = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Godot",
            name,
            Some(base),
        ));
        let ctor = ty.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
            e.ldarg(0).call(new_object.clone()).ret();
        })));
        (ty, ctor)
    };
    let structure = |module: &mut Module, name: &str| {
        module.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::SequentialLayout | TypeAttributes::Sealed,
            "Godot",
            name,
            Some(value_type.clone()),
        ))
    };

    let probe = module.add_static_class("Godot", "Probe").unwrap();
    let churn = fixed(&probe, "Churn", TypeSig::VOID, vec![], &|e| {
        // generation 2, GCCollectionMode.Forced, blocking, compacting
        e.ldc_i4(2).ldc_i4(1).ldc_i4(1).ldc_i4(1);
        e.call(collect.clone()).ret();
    });
    // Garbage in front of what the caller allocates next.
    let litter = |e: &mut Emitter| {
        for _ in 0..8 {
            e.new_array(byte.clone(), 4096).pop();
        }
    };

    let (godot_object, new_godot_object) = class(&mut module, "GodotObject", object.clone());
    let godot_object_base = TypeDefOrRef::TypeDef(godot_object.clone());
    let freed = field(&godot_object, "freed", TypeSig::BOOL);
    let engine_class = field(&godot_object, "engineClass", TypeSig::STRING);
    let use_object = fixed(
        &godot_object,
        "Use",
        TypeSig::VOID,
        vec![class_of(&godot_object)],
        &|e| {
            e.ldarg(0).ldfld(freed.clone()).if_then(|e| {
                e.ldarg(0).ldfld(engine_class.clone());
                e.newobj(new_disposed.clone()).throw();
            });
            e.call(churn.clone()).ret();
        },
    );
    // `Use(this); return this.<value>;`
    let getter = |ty: &Entry<TypeDef>, name: &str, value: &Entry<Field>, returns: TypeSig| {
        instance(ty, name, returns, vec![], &|e| {
            e.ldarg(0).call(use_object.clone());
            e.ldarg(0).ldfld(value.clone()).ret();
        });
    };
    instance(
        &godot_object,
        "IsClass",
        TypeSig::BOOL,
        vec![TypeSig::STRING],
        &|e| {
            e.ldarg(0).call(use_object.clone());
            e.ldarg(0).ldfld(engine_class.clone()).ldarg(1);
            e.call(same_text.clone()).ret();
        },
    );

    let (string_name, new_string_name) = class(&mut module, "StringName", object.clone());
    let text = field(&string_name, "text", TypeSig::STRING);
    instance(&string_name, "ToString", TypeSig::STRING, vec![], &|e| {
        e.call(churn.clone());
        e.ldarg(0).ldfld(text.clone()).ret();
    });

    let (node, new_node) = class(&mut module, "Node", godot_object_base.clone());
    let nodes = TypeSig::SzArray(Box::new(class_of(&node)));
    let name = field(&node, "name", TypeSig::STRING);
    let parent = field(&node, "parent", class_of(&node));
    let children = field(&node, "children", nodes);
    instance(&node, "get_Name", class_of(&string_name), vec![], &|e| {
        e.ldarg(0).call(use_object.clone());
        litter(e);
        e.newobj(new_string_name.clone());
        e.dup().ldarg(0).ldfld(name.clone()).stfld(text.clone());
        e.ret();
    });
    getter(&node, "GetParent", &parent, class_of(&node));
    instance(
        &node,
        "GetChildCount",
        TypeSig::INT32,
        vec![TypeSig::BOOL],
        &|e| {
            e.ldarg(0).call(use_object.clone());
            e.ldarg(0).ldfld(children.clone());
            e.op(OpCode::Ldlen).op(OpCode::Conv_I4).ret();
        },
    );
    instance(
        &node,
        "GetChild",
        class_of(&node),
        vec![TypeSig::INT32, TypeSig::BOOL],
        &|e| {
            e.ldarg(0).call(use_object.clone());
            let missing = e.label();
            e.ldarg(1).ldarg(0).ldfld(children.clone());
            e.op(OpCode::Ldlen).op(OpCode::Conv_I4);
            e.branch(OpCode::Bge_Un, missing);
            e.ldarg(0).ldfld(children.clone()).ldarg(1);
            e.op(OpCode::Ldelem_Ref).ret();
            e.mark(missing);
            e.ldnull().ret();
        },
    );

    let (tree, new_tree) = class(&mut module, "SceneTree", godot_object_base.clone());
    let root = field(&tree, "root", class_of(&node));
    let current_scene = field(&tree, "currentScene", class_of(&node));
    getter(&tree, "GetRoot", &root, class_of(&node));
    getter(&tree, "get_CurrentScene", &current_scene, class_of(&node));

    let main_loop = static_field(&probe, "mainLoop", class_of(&godot_object));
    let engine = module.add_static_class("Godot", "Engine").unwrap();
    fixed(
        &engine,
        "GetMainLoop",
        class_of(&godot_object),
        vec![],
        &|e| {
            e.call(churn.clone()).ldsfld(main_loop.clone()).ret();
        },
    );

    let rid = structure(&mut module, "Rid");
    let rid_id = field(&rid, "id", TypeSig::UINT64);
    let rid_sig = TypeSig::ValueType(TypeDefOrRef::TypeDef(rid));
    let rect = structure(&mut module, "Rect2");
    let rect_fields =
        ["x", "y", "width", "height"].map(|name| field(&rect, name, TypeSig::FLOAT32));
    let rect_sig = TypeSig::ValueType(TypeDefOrRef::TypeDef(rect));
    let (resource, _) = class(&mut module, "Resource", godot_object_base);
    let resource_rid = field(&resource, "rid", TypeSig::UINT64);
    instance(&resource, "GetRid", rid_sig.clone(), vec![], &|e| {
        let result = e.declare_local(rid_sig.clone());
        e.ldarg(0).call(use_object.clone());
        e.ldloca(result).ldarg(0).ldfld(resource_rid.clone());
        e.stfld(rid_id.clone()).ldloc(result).ret();
    });
    let (texture, new_texture) = class(&mut module, "Texture2D", TypeDefOrRef::TypeDef(resource));
    let (atlas_texture, new_atlas_texture) = class(
        &mut module,
        "AtlasTexture",
        TypeDefOrRef::TypeDef(texture.clone()),
    );
    let atlas = field(&atlas_texture, "atlas", class_of(&texture));
    let region = field(&atlas_texture, "region", rect_sig.clone());
    getter(&atlas_texture, "get_Atlas", &atlas, class_of(&texture));
    getter(&atlas_texture, "get_Region", &region, rect_sig);

    let bytes = TypeSig::SzArray(Box::new(TypeSig::BYTE));
    let (image, new_image) = class(&mut module, "Image", object);
    let data = field(&image, "data", bytes.clone());
    let format = field(&image, "format", TypeSig::INT32);
    let is_stuck = field(&image, "stuck", TypeSig::BOOL);
    let returning = |name: &str, value: i32| {
        instance(&image, name, TypeSig::INT32, vec![], &|e| {
            e.call(churn.clone()).ldc_i4(value).ret();
        });
    };
    returning("Decompress", 31);
    returning("GetWidth", 8);
    returning("GetHeight", 4);
    instance(
        &image,
        "Convert",
        TypeSig::VOID,
        vec![TypeSig::INT32],
        &|e| {
            e.call(churn.clone());
            let keep = e.label();
            e.ldarg(0).ldfld(is_stuck.clone());
            e.branch(OpCode::Brtrue, keep);
            e.ldarg(0).ldarg(1).stfld(format.clone());
            e.mark(keep);
            e.ret();
        },
    );
    instance(&image, "GetData", bytes, vec![], &|e| {
        e.call(churn.clone()).ldarg(0).ldfld(data.clone()).ret();
    });
    instance(&image, "GetFormat", TypeSig::INT32, vec![], &|e| {
        e.call(churn.clone()).ldarg(0).ldfld(format.clone()).ret();
    });
    instance(&image, "IsEmpty", TypeSig::BOOL, vec![], &|e| {
        e.ldarg(0).ldfld(data.clone()).ldnull();
        e.op(OpCode::Ceq).ret();
    });

    let readbacks = static_field(&probe, "readbacks", TypeSig::INT32);
    let server = module.add_static_class("Godot", "RenderingServer").unwrap();
    fixed(
        &server,
        "Texture2DGet",
        class_of(&image),
        vec![TypeSig::UINT64],
        &|e| {
            let result = e.declare_local(class_of(&image));
            let index = e.declare_local(TypeSig::INT32);
            let exists = e.label();
            e.ldarg(0).branch(OpCode::Brtrue, exists);
            e.ldnull().ret();
            e.mark(exists);
            e.ldsfld(readbacks.clone()).ldc_i4(1).op(OpCode::Add);
            e.stsfld(readbacks.clone());
            litter(e);
            e.newobj(new_image.clone()).stloc(result);
            // 8 x 4 pixels, and room for the mipmaps of texture 201.
            e.ldloc(result).ldc_i4(128);
            e.ldarg(0).ldc_i8(201).op(OpCode::Ceq);
            e.ldc_i4(16).op(OpCode::Mul).op(OpCode::Add);
            e.newarr(byte.clone()).stfld(data.clone());
            e.ldloc(result).ldarg(0).ldc_i8(200).op(OpCode::Ceq);
            e.stfld(is_stuck.clone());
            e.ldloc(result).ldc_i4(3).stfld(format.clone());
            let (top, end) = (e.label(), e.label());
            e.mark(top);
            e.ldloc(index).ldc_i4(32).branch(OpCode::Bge, end);
            let channels: [&dyn Fn(&mut Emitter); 4] = [
                &|e| {
                    e.ldloc(index).ldc_i4(7).op(OpCode::And);
                },
                &|e| {
                    e.ldloc(index).ldc_i4(3).op(OpCode::Shr);
                },
                &|e| {
                    e.ldarg(0).op(OpCode::Conv_I4);
                },
                &|e| {
                    e.ldc_i4(255);
                },
            ];
            for (channel, value) in channels.iter().enumerate() {
                e.ldloc(result).ldfld(data.clone());
                e.ldloc(index).ldc_i4(4).op(OpCode::Mul);
                e.ldc_i4(channel as i32).op(OpCode::Add);
                value(e);
                e.op(OpCode::Stelem_I1);
            }
            e.ldloc(index).ldc_i4(1).op(OpCode::Add).stloc(index);
            e.branch(OpCode::Br, top);
            e.mark(end);
            e.ldloc(result).ret();
        },
    );

    fixed(
        &probe,
        "Free",
        TypeSig::VOID,
        vec![class_of(&godot_object)],
        &|e| {
            e.ldarg(0).ldc_i4(1).stfld(freed.clone()).ret();
        },
    );
    let frame = fixed(
        &probe,
        "Frame",
        TypeSig::INT64,
        vec![TypeSig::INT64],
        &|e| {
            e.ldarg(0).ldc_i8(7).op(OpCode::Div);
            e.ldc_i8(7).op(OpCode::Mul);
            e.ldarg(0).ldc_i8(7).op(OpCode::Rem).op(OpCode::Add);
            e.ldc_i8(9).op(OpCode::Add).ret();
        },
    );
    frame.get_mut().impl_flags |= MethodImplFlags::NoInlining;
    fixed(&probe, "Readbacks", TypeSig::INT32, vec![], &|e| {
        e.ldsfld(readbacks.clone()).ret();
    });
    fixed(
        &probe,
        "SetMainLoop",
        TypeSig::VOID,
        vec![class_of(&godot_object)],
        &|e| {
            e.ldarg(0).stsfld(main_loop.clone()).ret();
        },
    );
    fixed(
        &probe,
        "MakeObject",
        TypeSig::OBJECT,
        vec![TypeSig::STRING],
        &|e| {
            e.newobj(new_godot_object.clone());
            e.dup().ldarg(0).stfld(engine_class.clone()).ret();
        },
    );
    let make_node = fixed(
        &probe,
        "MakeNode",
        class_of(&node),
        vec![TypeSig::STRING, class_of(&node), TypeSig::INT32],
        &|e| {
            litter(e);
            e.newobj(new_node.clone());
            e.dup().ldstr("Node").stfld(engine_class.clone());
            e.dup().ldarg(0).stfld(name.clone());
            e.dup().ldarg(1).stfld(parent.clone());
            e.dup().ldarg(2).newarr(TypeDefOrRef::TypeDef(node.clone()));
            e.stfld(children.clone()).ret();
        },
    );
    fixed(&probe, "MakeTree", TypeSig::OBJECT, vec![], &|e| {
        let made = e.declare_local(class_of(&tree));
        let made_root = e.declare_local(class_of(&node));
        litter(e);
        e.newobj(new_tree.clone()).stloc(made);
        e.ldloc(made).ldstr("SceneTree").stfld(engine_class.clone());
        e.ldstr("root").ldnull().ldc_i4(2).call(make_node.clone());
        e.stloc(made_root);
        e.ldloc(made).ldloc(made_root).stfld(root.clone());
        for (index, child) in ["Main", "Other"].into_iter().enumerate() {
            e.ldloc(made_root).ldfld(children.clone());
            e.ldc_i4(index as i32);
            e.ldstr(child).ldloc(made_root).ldc_i4(0);
            e.call(make_node.clone()).stelem_ref();
        }
        e.ldloc(made).ldloc(made_root).ldfld(children.clone());
        e.ldc_i4(0).op(OpCode::Ldelem_Ref);
        e.stfld(current_scene.clone());
        e.ldloc(made).ret();
    });
    fixed(
        &probe,
        "MakeTexture",
        TypeSig::OBJECT,
        vec![TypeSig::UINT64],
        &|e| {
            litter(e);
            e.newobj(new_texture.clone());
            e.dup().ldstr("Texture2D").stfld(engine_class.clone());
            e.dup().ldarg(0).stfld(resource_rid.clone()).ret();
        },
    );
    fixed(
        &probe,
        "MakeAtlas",
        TypeSig::OBJECT,
        vec![
            class_of(&texture),
            TypeSig::FLOAT32,
            TypeSig::FLOAT32,
            TypeSig::FLOAT32,
            TypeSig::FLOAT32,
        ],
        &|e| {
            litter(e);
            e.newobj(new_atlas_texture.clone());
            e.dup().ldstr("AtlasTexture").stfld(engine_class.clone());
            e.dup().ldarg(0).stfld(atlas.clone());
            for (index, part) in rect_fields.iter().enumerate() {
                e.dup().ldflda(region.clone());
                e.ldarg(index as u16 + 1).stfld(part.clone());
            }
            e.ret();
        },
    );
    module.write().unwrap()
}

/// Starts .NET with the stand-in loaded and stores the runtime; `None` where
/// .NET is not installed.
pub fn start() -> Option<Runtime> {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return None;
    }
    let runtime = Runtime::coreclr().unwrap();
    runtime
        .load_assembly_bytes("GodotSharp", &stand_in())
        .unwrap();
    hao_godot::set_runtime(runtime.clone()).ok().unwrap();
    Some(runtime)
}

/// Calls `Godot.Probe`'s `method`.
pub fn probe(
    runtime: &Runtime,
    method: &str,
    arguments: &[HandleCallArgument<'_>],
    result: HandleCallResultKind,
) -> HandleCallResult {
    let entry = runtime
        .method_pointer("GodotSharp", "Godot.Probe", method)
        .unwrap() as usize;
    // SAFETY: the tests pass the arguments `Probe`'s methods are declared
    // with, and name the kind of what they return.
    unsafe { runtime.call_with_handles(entry, arguments, result) }.unwrap()
}

/// Calls `Godot.Probe`'s `method`, which makes an object.
pub fn make(runtime: &Runtime, method: &str, arguments: &[HandleCallArgument<'_>]) -> ObjectHandle {
    match probe(runtime, method, arguments, HandleCallResultKind::Handle) {
        HandleCallResult::Handle(object) => object,
        other => panic!("{method} made {other:?}"),
    }
}

/// The pixels of the stand-in texture `rid`: 8 x 4, `[x, y, rid, 255]` each.
pub fn pixels_of(rid: u8) -> Vec<u8> {
    (0..4u8)
        .flat_map(|y| (0..8u8).flat_map(move |x| [x, y, rid, 255]))
        .collect()
}
