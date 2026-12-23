//! Typed handles to Unity objects, and their methods.

use std::sync::LazyLock;

use hao_il2cpp_runtime::{Il2CppString, Il2CppValue, Object, Result, SystemType, TypeInfo};

use crate::{
    binding::unity_class,
    il2cpp,
    lookup_cache::TypeObjectCache,
    values::{Color, Quaternion, RenderMode, Vector2, Vector3},
};

macro_rules! object_type {
    ($(#[$doc:meta])* $name:ident = $assembly:literal $namespace:literal $class:literal) => {
        $(#[$doc])*
        #[repr(transparent)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub struct $name(pub(crate) Object);

        unsafe impl Il2CppValue for $name {
            fn is_reference() -> bool {
                true
            }

            fn matches(ty: TypeInfo) -> bool {
                <Object as Il2CppValue>::matches(ty) && ty.namespace == $namespace && ty.name == $class
            }
        }

        impl $name {
            /// The assembly (`.dll` name without the extension) that defines the class.
            pub const ASSEMBLY: &'static str = $assembly;
            /// The class's namespace.
            pub const NAMESPACE: &'static str = $namespace;
            /// The class's name, without its namespace.
            pub const NAME: &'static str = $class;

            /// `object` as the object of this class it is.
            ///
            /// # Safety
            /// `object` must be null or an object of this class or one derived
            /// from it: its methods are called without checking.
            pub const unsafe fn from_object(object: Object) -> Self {
                Self(object)
            }

            /// The untyped managed object, for the [`runtime`](crate::runtime) API.
            pub fn object(&self) -> Object {
                self.0
            }

            /// Whether this is a null reference. A destroyed object isn't null;
            /// check [`is_alive`](Self::is_alive) for that.
            pub fn is_null(&self) -> bool {
                self.0.is_null()
            }

            /// `Object.name`: the name shown in Unity's hierarchy.
            pub fn name(&self) -> Result<String> {
                let name = object_get_name(UnityObject(self.0))?;
                Ok(name.to_rust().unwrap_or_default())
            }

            /// Sets `Object.name`.
            pub fn set_name(&self, name: &str) -> Result<()> {
                object_set_name(UnityObject(self.0), il2cpp()?.string(name)?)
            }

            /// Keeps the object when a new scene loads. Only works for GameObjects;
            /// for assets (`Material`, `Texture2D`) use [`set_hide_flags`](Self::set_hide_flags).
            pub fn dont_destroy_on_load(&self) -> Result<()> {
                object_dont_destroy_on_load(UnityObject(self.0))
            }

            /// Sets the object's `HideFlags`. `HideFlags::HIDE_AND_DONT_SAVE` keeps a
            /// runtime-created asset from being unloaded on scene load.
            pub fn set_hide_flags(&self, flags: crate::HideFlags) -> Result<()> {
                object_set_hide_flags(UnityObject(self.0), flags)
            }

            /// Whether the object is still alive (Unity's `(bool)obj`): `false` once
            /// it has been destroyed, even though the managed wrapper still exists.
            pub fn is_alive(&self) -> Result<bool> {
                object_is_alive(UnityObject(self.0))
            }

            /// Destroys the object at the end of the frame.
            pub fn destroy(&self) -> Result<()> {
                object_destroy(UnityObject(self.0))
            }
        }
    };
}

// `UnityEngine.Object`, the base of everything Unity manages. These are called
// with the object as the managed `this`, from the `object_type!` methods.
unity_class! {
    fns "UnityEngine.CoreModule" "UnityEngine" "Object"; check object_bindings_check;
    pub(crate) fn object_get_name(object: UnityObject) -> Il2CppString = "get_name";
    pub(crate) fn object_set_name(object: UnityObject, name: Il2CppString) -> () = "set_name";
    pub(crate) fn object_dont_destroy_on_load(object: UnityObject) -> () = "DontDestroyOnLoad";
    pub(crate) fn object_destroy(object: UnityObject) -> () = "Destroy";
    pub(crate) fn object_find_objects_of_type(ty: SystemType) -> Object = "FindObjectsOfType";
    pub(crate) fn object_set_hide_flags(object: UnityObject, flags: crate::HideFlags) -> () = "set_hideFlags";
    // Unity's `(bool)obj`: false once the object has been destroyed.
    pub(crate) fn object_is_alive(object: UnityObject) -> bool = "op_Implicit";
}

/// A component type, for [`GameObject::add_component`].
///
/// Every component wrapper in this crate implements it. A mod can wrap its
/// own (or the game's) `MonoBehaviour` the same way by naming the class.
///
/// A wrapper is made by the queries that ask for it. Making one of an object
/// got another way is unsafe, since nothing checks what the object is:
///
/// ```compile_fail,E0133
/// use hao_il2cpp_unity::{Camera, runtime::Object};
///
/// fn as_camera(object: Object) -> Camera {
///     Camera::from_object(object)
/// }
/// ```
pub trait ComponentType: Il2CppValue {
    /// The assembly (`.dll` name without the extension) that defines the class.
    const ASSEMBLY: &'static str;
    /// The class's namespace.
    const NAMESPACE: &'static str;
    /// The class's name, without its namespace.
    const NAME: &'static str;

    /// Wraps a managed object known to be of this class.
    ///
    /// # Safety
    /// `object` must be null or an object of this class or one derived from
    /// it: its methods are called without checking.
    unsafe fn from_object(object: Object) -> Self;
    /// The untyped managed object.
    fn object(&self) -> Object;

    /// `Component.gameObject`: the game object this component is attached to.
    fn game_object(&self) -> Result<GameObject> {
        component_game_object(Component(self.object()))
    }

    /// `Component.transform`: the transform of this component's game object.
    fn transform(&self) -> Result<Transform> {
        component_transform(Component(self.object()))
    }

    /// `GetComponent<U>()` on this component's game object, or `None` if absent.
    fn get_component<U: ComponentType>(&self) -> Result<Option<U>> {
        let found = component_get_component(Component(self.object()), component_type::<U>()?)?;
        // SAFETY: `GetComponent` gives a component of the type it was asked for.
        Ok((!found.is_null()).then(|| unsafe { U::from_object(found.0) }))
    }

    /// Whether the component is enabled. For `Behaviour`-derived components
    /// (`MonoBehaviour`, `Canvas`, …); meaningless on a plain `Transform`.
    fn is_enabled(&self) -> Result<bool> {
        behaviour_get_enabled(Component(self.object()))
    }

    /// Enables or disables the component (`Behaviour.enabled`); a disabled
    /// `MonoBehaviour` gets no `Update` calls.
    fn set_enabled(&self, enabled: bool) -> Result<()> {
        behaviour_set_enabled(Component(self.object()), enabled)
    }
}

// `UnityEngine.Component` and `UnityEngine.Behaviour` methods, called with the
// component as `this` from the `ComponentType` trait.
unity_class! {
    fns "UnityEngine.CoreModule" "UnityEngine" "Component"; check component_bindings_check;
    pub(crate) fn component_game_object(component: Component) -> GameObject = "get_gameObject";
    pub(crate) fn component_transform(component: Component) -> Transform = "get_transform";
    pub(crate) fn component_get_component(component: Component, ty: SystemType) -> Component = "GetComponent";
}
unity_class! {
    fns "UnityEngine.CoreModule" "UnityEngine" "Behaviour"; check behaviour_bindings_check;
    pub(crate) fn behaviour_get_enabled(component: Component) -> bool = "get_enabled";
    pub(crate) fn behaviour_set_enabled(component: Component, enabled: bool) -> () = "set_enabled";
}

/// The `System.Type` of a component type `T`, for the Unity query methods,
/// looked up on first use.
fn component_type<T: ComponentType>() -> Result<SystemType> {
    static TYPE_OBJECTS: LazyLock<TypeObjectCache> = LazyLock::new(TypeObjectCache::new);
    let il2cpp = il2cpp()?;
    TYPE_OBJECTS.get::<T>(|| {
        let class = il2cpp.class(T::ASSEMBLY, T::NAMESPACE, T::NAME)?;
        // SAFETY: `type_object` gives the class's `System.Type`.
        Ok(unsafe { SystemType::from_object(class.type_object()) })
    })
}

/// Collects the elements of a managed `T[]` whose object is `array`.
fn read_object_array<T: ComponentType>(array: Object) -> Vec<T> {
    // SAFETY: the engine returned `array` as a `T[]`, an array of references.
    let elements = unsafe { hao_il2cpp_runtime::Array::<Object>::from_object(array) };
    let elements = elements.to_vec().into_iter();
    // SAFETY: every element of a `T[]` is a `T` or null.
    elements
        .map(|element| unsafe { T::from_object(element) })
        .collect()
}

/// Every active object of type `T` in the loaded scenes (`Object.FindObjectsOfType`).
///
/// Call this on Unity's main thread (e.g. in [`on_update`](crate::on_update) or
/// [`on_scene_loaded`](crate::on_scene_loaded)).
pub fn find_objects_of_type<T: ComponentType>() -> Result<Vec<T>> {
    let array = object_find_objects_of_type(component_type::<T>()?)?;
    Ok(read_object_array(array))
}

/// The first active object of type `T`, or `None` (`Object.FindObjectOfType`).
pub fn find_object_of_type<T: ComponentType>() -> Result<Option<T>> {
    Ok(find_objects_of_type::<T>()?.into_iter().next())
}

macro_rules! component_type {
    ($(#[$doc:meta])* $name:ident = $assembly:literal $namespace:literal $class:literal) => {
        object_type!($(#[$doc])* $name = $assembly $namespace $class);

        impl ComponentType for $name {
            const ASSEMBLY: &'static str = $assembly;
            const NAMESPACE: &'static str = $namespace;
            const NAME: &'static str = $class;

            unsafe fn from_object(object: Object) -> Self {
                Self(object)
            }

            fn object(&self) -> Object {
                self.0
            }
        }
    };
}

object_type!(
    /// `UnityEngine.Object`, the base of everything Unity manages.
    UnityObject = "UnityEngine.CoreModule" "UnityEngine" "Object"
);
object_type!(
    /// `UnityEngine.GameObject`: an object in the scene, which holds components.
    ///
    /// ```no_run
    /// use hao_il2cpp_unity::{ComponentType, GameObject, Transform, Vector3};
    ///
    /// fn main() -> Result<(), hao_il2cpp_unity::runtime::Error> {
    ///     // A new object, parented under the game's player.
    ///     let marker = GameObject::new("marker")?;
    ///     if let Some(player) = GameObject::find("Player")? {
    ///         marker.transform()?.set_parent(player.transform()?, false)?;
    ///         marker.transform()?.set_local_position(Vector3::UP * 2.0)?;
    ///         let tf: Option<Transform> = player.get_component()?;
    ///         println!("player at {:?}", tf.unwrap().position()?);
    ///     }
    ///     Ok(())
    /// }
    /// ```
    GameObject = "UnityEngine.CoreModule" "UnityEngine" "GameObject"
);
component_type!(
    /// `UnityEngine.Component`.
    Component = "UnityEngine.CoreModule" "UnityEngine" "Component"
);
component_type!(
    /// `UnityEngine.Transform`: position in the scene and the parent/child hierarchy.
    Transform = "UnityEngine.CoreModule" "UnityEngine" "Transform"
);
component_type!(
    /// `UnityEngine.RectTransform`, the transform of UI elements.
    RectTransform = "UnityEngine.CoreModule" "UnityEngine" "RectTransform"
);
component_type!(
    /// `UnityEngine.Canvas`, the root of a UI.
    Canvas = "UnityEngine.UIModule" "UnityEngine" "Canvas"
);
component_type!(
    /// `TMPro.TextMeshProUGUI`, TextMeshPro text in a UI.
    TextMeshPro = "Unity.TextMeshPro" "TMPro" "TextMeshProUGUI"
);
component_type!(
    /// `UnityEngine.Camera`, passed to [`on_render`](crate::on_render) callbacks.
    Camera = "UnityEngine.CoreModule" "UnityEngine" "Camera"
);
object_type!(
    /// `UnityEngine.Shader`.
    Shader = "UnityEngine.CoreModule" "UnityEngine" "Shader"
);
object_type!(
    /// `UnityEngine.Material`, e.g. for a [`gl`](crate::gl) drawing pass.
    Material = "UnityEngine.CoreModule" "UnityEngine" "Material"
);

unity_class! {
    Shader => "UnityEngine.CoreModule" "UnityEngine" "Shader"; check shader_bindings_check;
    pub(crate) static fn find_raw(name: Il2CppString) -> Shader = "Find";
}

impl Shader {
    /// `Shader.Find(name)`, or `None` if the shader isn't present.
    pub fn find(name: &str) -> Result<Option<Shader>> {
        let shader = Shader::find_raw(il2cpp()?.string(name)?)?;
        Ok((!shader.is_null()).then_some(shader))
    }
}

unity_class! {
    Material => "UnityEngine.CoreModule" "UnityEngine" "Material"; check material_bindings_check;
    pub(crate) fn ctor(&self, shader: Shader) -> () = ".ctor";
    /// Activates pass `pass` for drawing (returns whether it can be rendered).
    /// Call this before a [`gl`](crate::gl) primitive so it has a material.
    pub fn set_pass(&self, pass: i32) -> bool = "SetPass";
    /// `Material.color`: the shader's main colour (`_Color`), which tints what it draws.
    pub fn set_color(&self, color: Color) -> () = "set_color";
    pub(crate) fn set_main_texture_raw(&self, texture: Object) -> () = "set_mainTexture";
}

impl Material {
    /// `new Material(shader)`.
    pub fn new(shader: Shader) -> Result<Material> {
        let object = Material(
            il2cpp()?
                .class(Self::ASSEMBLY, Self::NAMESPACE, Self::NAME)?
                .new_object(),
        );
        object.ctor(shader)?;
        Ok(object)
    }

    /// `Material.mainTexture`: the shader's main texture (`_MainTex`).
    pub fn set_main_texture(&self, texture: Texture2D) -> Result<()> {
        self.set_main_texture_raw(texture.0)
    }
}

object_type!(
    /// `UnityEngine.Texture2D`.
    Texture2D = "UnityEngine.CoreModule" "UnityEngine" "Texture2D"
);

unity_class! {
    Texture2D => "UnityEngine.CoreModule" "UnityEngine" "Texture2D"; check texture2d_bindings_check;
    pub(crate) fn ctor(&self, width: i32, height: i32, format: crate::TextureFormat, mip_chain: bool) -> () = ".ctor";
    pub(crate) fn load_raw_data(&self, data: Object) -> () = "LoadRawTextureData";
    pub(crate) fn apply(&self) -> () = "Apply";
    pub(crate) fn set_pixels_raw(&self, x: i32, y: i32, width: i32, height: i32, colors: Object, mip_level: i32) -> () = "SetPixels";
}
// set_filterMode is declared on the Texture base class.
unity_class! {
    Texture2D => "UnityEngine.CoreModule" "UnityEngine" "Texture"; check texture_bindings_check;
    /// How the texture is sampled (`Point` avoids blending neighbouring texels).
    pub fn set_filter_mode(&self, mode: crate::FilterMode) -> () = "set_filterMode";
}

impl Texture2D {
    /// `new Texture2D(width, height, format, mipChain: false)`.
    pub fn new(width: i32, height: i32, format: crate::TextureFormat) -> Result<Texture2D> {
        let object = Texture2D(
            il2cpp()?
                .class(Self::ASSEMBLY, Self::NAMESPACE, Self::NAME)?
                .new_object(),
        );
        object.ctor(width, height, format, false)?;
        Ok(object)
    }

    /// Uploads raw pixel bytes (matching the texture's format), then applies them.
    pub fn load_raw(&self, bytes: &[u8]) -> Result<()> {
        self.load_raw_data(il2cpp()?.byte_array(bytes)?)?;
        self.apply()
    }

    /// `SetPixels` on a block, then `Apply`: writes `colors` (`width * height`
    /// of them, a row at a time) to the block whose first pixel is `(x, y)`,
    /// leaving the rest of the texture as it is. Rows are in the order
    /// [`load_raw`](Self::load_raw) takes them.
    pub fn set_pixels(
        &self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        colors: &[Color],
    ) -> Result<()> {
        if colors.len() != (width.max(0) as usize) * (height.max(0) as usize) {
            return Err(hao_il2cpp_runtime::Error::Signature(format!(
                "Texture2D.SetPixels: {} colours for a {width}x{height} block",
                colors.len()
            )));
        }
        self.set_pixels_raw(x, y, width, height, crate::mesh::color_array(colors)?, 0)?;
        self.apply()
    }
}

object_type!(
    /// `UnityEngine.Mesh`: vertices and triangles, built from slices and drawn
    /// with [`Mesh::draw_now`]. See the [`mesh`](crate::mesh) module.
    Mesh = "UnityEngine.CoreModule" "UnityEngine" "Mesh"
);

unity_class! {
    Mesh => "UnityEngine.CoreModule" "UnityEngine" "Mesh"; check mesh_bindings_check;
    pub(crate) fn ctor(&self) -> () = ".ctor";
    /// `Mesh.Clear`: removes every vertex and triangle, to build the mesh anew.
    pub fn clear(&self) -> () = "Clear";
    /// `Mesh.MarkDynamic`: says the mesh is rebuilt often, so the engine
    /// keeps its buffers ready for that.
    pub fn mark_dynamic(&self) -> () = "MarkDynamic";
    pub(crate) fn set_vertices_raw(&self, vertices: Object) -> () = "set_vertices";
    pub(crate) fn set_uv_raw(&self, uv: Object) -> () = "set_uv";
    pub(crate) fn set_colors_raw(&self, colors: Object) -> () = "set_colors";
    pub(crate) fn set_triangles_raw(&self, triangles: Object) -> () = "set_triangles";
}

object_type!(
    /// `UnityEngine.RenderTexture`, an off-screen render target.
    RenderTexture = "UnityEngine.CoreModule" "UnityEngine" "RenderTexture"
);

unity_class! {
    RenderTexture => "UnityEngine.CoreModule" "UnityEngine" "RenderTexture"; check render_texture_bindings_check;
    pub(crate) fn ctor(&self, width: i32, height: i32, depth: i32) -> () = ".ctor";
    pub(crate) static fn get_active() -> RenderTexture = "get_active";
    pub(crate) static fn set_active_raw(target: RenderTexture) -> () = "set_active";
}

impl RenderTexture {
    /// `new RenderTexture(width, height, depth)` (depth is the depth-buffer bits,
    /// e.g. 0 for a colour-only target).
    pub fn new(width: i32, height: i32, depth: i32) -> Result<RenderTexture> {
        let object = RenderTexture(
            il2cpp()?
                .class(Self::ASSEMBLY, Self::NAMESPACE, Self::NAME)?
                .new_object(),
        );
        object.ctor(width, height, depth)?;
        Ok(object)
    }

    /// `RenderTexture.active`, the target GL and camera drawing goes to.
    pub fn active() -> Result<Option<RenderTexture>> {
        let rt = RenderTexture::get_active()?;
        Ok((!rt.is_null()).then_some(rt))
    }

    /// Sets `RenderTexture.active`. Pass `None` to restore the back buffer.
    pub fn set_active(target: Option<RenderTexture>) -> Result<()> {
        RenderTexture::set_active_raw(target.unwrap_or(RenderTexture(Object::NULL)))
    }

    /// How the texture is sampled (inherited from `Texture`).
    pub fn set_filter_mode(&self, mode: crate::FilterMode) -> Result<()> {
        Texture2D(self.0).set_filter_mode(mode)
    }
}

component_type!(
    /// `UnityEngine.UI.RawImage`, a UI element that draws a raw [`Texture2D`] or
    /// [`RenderTexture`].
    RawImage = "UnityEngine.UI" "UnityEngine.UI" "RawImage"
);

unity_class! {
    RawImage => "UnityEngine.UI" "UnityEngine.UI" "RawImage"; check raw_image_bindings_check;
    /// The texture the image displays.
    pub fn set_texture(&self, texture: Object) -> () = "set_texture";
}

unity_class! {
    GameObject => "UnityEngine.CoreModule" "UnityEngine" "GameObject"; check game_object_bindings_check;
    pub(crate) fn ctor(&self, name: Il2CppString) -> () = ".ctor";
    pub(crate) static fn find_raw(name: Il2CppString) -> GameObject = "Find";
    pub(crate) fn add_component_raw(&self, ty: SystemType) -> Component = "AddComponent";
    pub(crate) fn get_component_raw(&self, ty: SystemType) -> Component = "GetComponent";
    /// The object's transform, which every game object has.
    pub fn transform(&self) -> Transform = "get_transform";
    /// `SetActive`: shows or hides the object and its children; inactive
    /// objects aren't updated or drawn.
    pub fn set_active(&self, active: bool) -> () = "SetActive";
    /// Whether the object itself is active (its own flag, ignoring parents).
    pub fn is_active(&self) -> bool = "get_activeSelf";
    /// Whether the object is active, taking its parents into account.
    pub fn is_active_in_hierarchy(&self) -> bool = "get_activeInHierarchy";
    pub(crate) fn get_tag(&self) -> Il2CppString = "get_tag";
    pub(crate) fn set_tag_raw(&self, tag: Il2CppString) -> () = "set_tag";
    pub(crate) fn compare_tag_raw(&self, tag: Il2CppString) -> bool = "CompareTag";
    /// The object's layer (0 to 31), which cameras and physics filter on.
    pub fn layer(&self) -> i32 = "get_layer";
    /// Moves the object to layer `layer` (0 to 31).
    pub fn set_layer(&self, layer: i32) -> () = "set_layer";
}

impl GameObject {
    /// `new GameObject(name)`.
    pub fn new(name: &str) -> Result<Self> {
        let il2cpp = il2cpp()?;
        let object = GameObject(
            il2cpp
                .class(Self::ASSEMBLY, Self::NAMESPACE, Self::NAME)?
                .new_object(),
        );
        object.ctor(il2cpp.string(name)?)?;
        Ok(object)
    }

    /// `GameObject.Find(name)`: an active object by name or path, such as `Canvas/Menu`.
    pub fn find(name: &str) -> Result<Option<Self>> {
        let found = GameObject::find_raw(il2cpp()?.string(name)?)?;
        Ok((!found.is_null()).then_some(found))
    }

    /// `AddComponent(typeof(T))`.
    pub fn add_component<T: ComponentType>(&self) -> Result<T> {
        let class = il2cpp()?.class(T::ASSEMBLY, T::NAMESPACE, T::NAME)?;
        // SAFETY: `type_object` gives the class's `System.Type`.
        let component_type = unsafe { SystemType::from_object(class.type_object()) };
        let component = self.add_component_raw(component_type)?;
        // SAFETY: `AddComponent` gives a component of the type it was asked for.
        Ok(unsafe { T::from_object(component.0) })
    }

    /// `GetComponent<T>()`, or `None` if the object has no such component.
    pub fn get_component<T: ComponentType>(&self) -> Result<Option<T>> {
        let found = self.get_component_raw(component_type::<T>()?)?;
        // SAFETY: `GetComponent` gives a component of the type it was asked for.
        Ok((!found.is_null()).then(|| unsafe { T::from_object(found.0) }))
    }

    /// The transform as a [`RectTransform`], which objects with UI components have.
    pub fn rect_transform(&self) -> Result<Option<RectTransform>> {
        let transform = self.transform()?;
        let class = unsafe { il2cpp()?.class_of(transform.0) };
        Ok((class.name() == RectTransform::NAME).then_some(RectTransform(transform.0)))
    }

    /// The object's tag, which games use to label kinds of objects (`"Player"`).
    pub fn tag(&self) -> Result<String> {
        Ok(self.get_tag()?.to_rust().unwrap_or_default())
    }

    /// Sets the tag; it must be one defined in the game's tag manager.
    pub fn set_tag(&self, tag: &str) -> Result<()> {
        self.set_tag_raw(il2cpp()?.string(tag)?)
    }

    /// Whether the object has tag `tag` (`CompareTag`).
    pub fn compare_tag(&self, tag: &str) -> Result<bool> {
        self.compare_tag_raw(il2cpp()?.string(tag)?)
    }
}

unity_class! {
    Transform => "UnityEngine.CoreModule" "UnityEngine" "Transform"; check transform_bindings_check;
    /// Re-parents this transform under `parent`. With `world_position_stays`
    /// the object keeps its place in the world; without, its local position,
    /// rotation and scale are kept relative to the new parent.
    pub fn set_parent(&self, parent: Transform, world_position_stays: bool) -> () = "SetParent";
    /// Scale relative to the parent.
    pub fn set_local_scale(&self, scale: Vector3) -> () = "set_localScale";
    /// World-space position.
    pub fn position(&self) -> Vector3 = "get_position";
    /// Moves the transform to a world-space position.
    pub fn set_position(&self, position: Vector3) -> () = "set_position";
    /// Position relative to the parent.
    pub fn local_position(&self) -> Vector3 = "get_localPosition";
    /// Moves the transform to a position relative to its parent.
    pub fn set_local_position(&self, position: Vector3) -> () = "set_localPosition";
    /// World-space rotation as Euler angles in degrees.
    pub fn euler_angles(&self) -> Vector3 = "get_eulerAngles";
    /// World-space rotation.
    pub fn rotation(&self) -> Quaternion = "get_rotation";
    /// Sets the world-space rotation; see [`Quaternion::euler`].
    pub fn set_rotation(&self, rotation: Quaternion) -> () = "set_rotation";
    pub(crate) fn get_parent(&self) -> Transform = "get_parent";
    /// The number of direct children.
    pub fn child_count(&self) -> i32 = "get_childCount";
    /// The direct child at `index`, from 0 to [`child_count`](Self::child_count).
    pub fn child(&self, index: i32) -> Transform = "GetChild";
    pub(crate) fn find_child(&self, path: Il2CppString) -> Transform = "Find";
}

impl Transform {
    /// The parent transform, or `None` at the scene root.
    pub fn parent(&self) -> Result<Option<Transform>> {
        let parent = self.get_parent()?;
        Ok((!parent.is_null()).then_some(parent))
    }

    /// A descendant by name or path (e.g. `"HUD/Health"`), or `None`.
    pub fn find(&self, path: &str) -> Result<Option<Transform>> {
        let found = self.find_child(il2cpp()?.string(path)?)?;
        Ok((!found.is_null()).then_some(found))
    }
}

unity_class! {
    Camera => "UnityEngine.CoreModule" "UnityEngine" "Camera"; check camera_bindings_check;
    pub(crate) static fn get_main() -> Camera = "get_main";
    /// Projects a world-space point to screen pixels (origin bottom-left; `z` is
    /// the distance in front of the camera, negative when behind it).
    pub fn world_to_screen_point(&self, position: Vector3) -> Vector3 = "WorldToScreenPoint";
    /// The camera's viewport width in pixels.
    pub fn pixel_width(&self) -> i32 = "get_pixelWidth";
    /// The camera's viewport height in pixels.
    pub fn pixel_height(&self) -> i32 = "get_pixelHeight";
    // Unity calls FireOnPostRender from native after each camera renders.
    pub(crate) hook fn fire_on_post_render(Camera) -> () = "FireOnPostRender";
}

impl Camera {
    /// `Camera.main`: the first enabled camera tagged `MainCamera`, or `None`.
    pub fn main() -> Result<Option<Camera>> {
        let camera = Camera::get_main()?;
        Ok((!camera.0.is_null()).then_some(camera))
    }
}

impl RectTransform {
    /// This as a plain [`Transform`] (a `RectTransform` is one), for parenting
    /// and hierarchy queries.
    pub fn as_transform(&self) -> Transform {
        Transform(self.0)
    }

    /// Anchors and pivot, each from (0, 0) at the bottom left of the parent to (1, 1) at the top right.
    pub fn set_anchors(&self, min: Vector2, max: Vector2, pivot: Vector2) -> Result<()> {
        self.set_anchor_min(min)?;
        self.set_anchor_max(max)?;
        self.set_pivot(pivot)
    }
}

unity_class! {
    RectTransform => "UnityEngine.CoreModule" "UnityEngine" "RectTransform"; check rect_transform_bindings_check;
    pub(crate) fn set_anchor_min(&self, anchor: Vector2) -> () = "set_anchorMin";
    pub(crate) fn set_anchor_max(&self, anchor: Vector2) -> () = "set_anchorMax";
    pub(crate) fn set_pivot(&self, pivot: Vector2) -> () = "set_pivot";
    /// The pivot's position relative to the anchors, in pixels with y up.
    pub fn set_anchored_position(&self, position: Vector2) -> () = "set_anchoredPosition";
    /// Sets `sizeDelta`: the element's size in pixels when its anchors meet,
    /// otherwise how much bigger it is than the area between them.
    pub fn set_size(&self, size: Vector2) -> () = "set_sizeDelta";
}

unity_class! {
    Canvas => "UnityEngine.UIModule" "UnityEngine" "Canvas"; check canvas_bindings_check;
    /// Whether the canvas draws over the screen, through a camera, or in the world.
    pub fn set_render_mode(&self, mode: RenderMode) -> () = "set_renderMode";
    /// Canvases with a higher order draw on top.
    pub fn set_sorting_order(&self, order: i32) -> () = "set_sortingOrder";
}

unity_class! {
    TextMeshPro => "Unity.TextMeshPro" "TMPro" "TMP_Text"; check text_mesh_pro_bindings_check;
    pub(crate) fn set_text_raw(&self, text: Il2CppString) -> () = "set_text";
    /// The font size in points.
    pub fn set_font_size(&self, size: f32) -> () = "set_fontSize";
    /// The text's colour.
    pub fn set_color(&self, color: Color) -> () = "set_color";
}

impl TextMeshPro {
    /// Replaces the displayed text (TextMeshPro rich-text tags are honoured).
    pub fn set_text(&self, text: &str) -> Result<()> {
        self.set_text_raw(il2cpp()?.string(text)?)
    }
}

/// Resolves every object/component binding, for [`check_bindings`](crate::check_bindings).
pub(crate) fn check(out: &mut Vec<(String, hao_il2cpp_runtime::Error)>) {
    object_bindings_check(out);
    component_bindings_check(out);
    behaviour_bindings_check(out);
    game_object_bindings_check(out);
    transform_bindings_check(out);
    camera_bindings_check(out);
    shader_bindings_check(out);
    material_bindings_check(out);
    texture2d_bindings_check(out);
    texture_bindings_check(out);
    mesh_bindings_check(out);
    render_texture_bindings_check(out);
    raw_image_bindings_check(out);
    rect_transform_bindings_check(out);
    canvas_bindings_check(out);
    text_mesh_pro_bindings_check(out);
}
