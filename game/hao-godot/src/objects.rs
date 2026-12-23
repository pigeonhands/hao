//! Godot objects as Rust types with methods.
//!
//! A [`SceneTree`], [`Node`] or [`Texture2D`] holds its object by a GC handle,
//! and every method reads the object out of the handle inside managed code. No
//! address is ever held, so a value can be kept from one frame to the next,
//! and the collector is free to move the object at any time. Cloning one is
//! cheap and shares the handle; dropping one is fine on any thread (see
//! [`SharedObjectHandle`]).
//!
//! The methods call into the runtime stored with
//! [`set_runtime`](crate::set_runtime). Godot's API belongs to its main
//! thread: call them from an [`on_process`](crate::on_process) callback or
//! through [`dispatch`](crate::dispatch).
//!
//! ```no_run
//! use hao_godot::{Node, SceneTree};
//!
//! /// Prints a node and everything below it.
//! fn print_tree(node: &Node, depth: usize) -> hao_runtime::Result<()> {
//!     println!("{:indent$}{}", "", node.name()?, indent = depth * 2);
//!     for child in node.children()? {
//!         print_tree(&child, depth + 1)?;
//!     }
//!     Ok(())
//! }
//!
//! fn queue_a_print() -> hao_runtime::Result<()> {
//!     hao_godot::dispatch::queue(|| {
//!         let printed = SceneTree::current()
//!             .and_then(|tree| tree.root())
//!             .and_then(|root| print_tree(&root, 0));
//!         if let Err(error) = printed {
//!             println!("could not walk the tree: {error}");
//!         }
//!     })
//! }
//! ```
//!
//! # Freed objects
//!
//! Godot frees a node when the game says so, whoever still holds the C#
//! object. A method of a freed object throws in C#, which arrives here as
//! [`Error::Managed`] with the type name `System.ObjectDisposedException`:
//!
//! ```no_run
//! use hao_godot::Node;
//! use hao_runtime::{Error, Result};
//!
//! /// The node's name, or `None` once Godot has freed it.
//! fn name_while_it_lives(node: &Node) -> Result<Option<String>> {
//!     match node.name() {
//!         Ok(name) => Ok(Some(name)),
//!         Err(Error::Managed { type_name, .. })
//!             if type_name == "System.ObjectDisposedException" =>
//!         {
//!             Ok(None)
//!         }
//!         Err(error) => Err(error),
//!     }
//! }
//! ```
//!
//! # In a hook on compiled code
//!
//! A thread there is in cooperative GC mode
//! (see [`gc_mode`](hao_runtime::gc_mode)), where methods can't be looked up.
//! The calls work once each has been made elsewhere and
//! [`Runtime::warm_try_call`](crate::Runtime::warm_try_call) has run;
//! [`warm_texture_readback`](crate::engine::image::warm_texture_readback)
//! does all of that for [`Texture2D::read_rgba`].
//!
//! # Anything else
//!
//! For a method that has no wrapper here, call one of the
//! [`engine`](crate::engine) bindings, or one of your own, on the object's
//! [`handle`](Node::handle), and turn an object it returns into one of these
//! types with [`from_handle`](Node::from_handle):
//!
//! ```no_run
//! use hao_godot::{engine::node, Node};
//! use hao_runtime::Result;
//!
//! fn owner(of: &Node) -> Result<Option<Node>> {
//!     let runtime = hao_godot::runtime()?;
//!     let get_owner = node::GET_OWNER.resolve(runtime)?;
//!     // SAFETY: `Node Node.get_Owner()`, on a node.
//!     let owner = unsafe { runtime.call_on_handle_returning_handle(get_owner, of.handle(), &[]) }?;
//!     // SAFETY: what it returns is a node.
//!     Ok((!owner.is_null()).then(|| unsafe { Node::from_handle(owner.into()) }))
//! }
//! ```

use std::sync::atomic::{AtomicBool, Ordering};

use hao_runtime::{Binding, Error, ObjectHandle, Result, Runtime, SharedObjectHandle};

use crate::engine::{
    engine, godot_object, image::TextureRgba, node, scene_tree, string_name, texture_readback,
};

macro_rules! object_type {
    ($(#[$documentation:meta])* $name:ident, $managed:literal) => {
        $(#[$documentation])*
        #[derive(Debug, Clone)]
        pub struct $name {
            object: SharedObjectHandle,
        }

        impl $name {
            #[doc = concat!("Wraps a `", $managed, "` got another way.")]
            ///
            /// # Safety
            #[doc = concat!(
                "The handle's object is a `", $managed, "` or derives from it. ",
                "A null handle is allowed: every method is then an error."
            )]
            pub unsafe fn from_handle(object: SharedObjectHandle) -> Self {
                Self { object }
            }

            /// The object's handle, for calls that have no method here.
            pub fn handle(&self) -> &SharedObjectHandle {
                &self.object
            }

            /// The runtime, and the object to call a method on: never null,
            /// which Godot's methods would pass on to the engine unchecked.
            fn receiver(&self) -> Result<(&'static Runtime, &ObjectHandle)> {
                if self.object.is_null() {
                    return Err(Error::Other(concat!("the ", $managed, " is null").into()));
                }
                // Those a pump would free, where none is set up.
                hao_runtime::free_pending_handles();
                Ok((crate::runtime()?, &self.object))
            }
        }
    };
}

/// Calls `method`, a method of `object` returning another object, and gives
/// that rooted; `None` for `null`.
///
/// # Safety
/// `method` is an instance method of the class of `object` that takes
/// `arguments`, integers all, and returns an object.
unsafe fn object_from(
    runtime: &Runtime,
    method: &Binding,
    object: &ObjectHandle,
    arguments: &[u64],
) -> Result<Option<SharedObjectHandle>> {
    let entry = method.resolve(runtime)?;
    // SAFETY: by this function's contract.
    let returned = unsafe { runtime.call_on_handle_returning_handle(entry, object, arguments) }?;
    Ok((!returned.is_null()).then(|| returned.into()))
}

object_type! {
    /// The game's `Godot.SceneTree`: every node there is.
    SceneTree, "Godot.SceneTree"
}

impl SceneTree {
    /// The running game's tree (`Engine.GetMainLoop()`).
    ///
    /// # Errors
    /// The engine has no main loop yet, or one of its own kind that is not a
    /// `SceneTree`.
    pub fn current() -> Result<Self> {
        // The main loop stays the same object for as long as the game runs.
        static IS_A_TREE: AtomicBool = AtomicBool::new(false);

        let runtime = crate::runtime()?;
        let get_main_loop = engine::GET_MAIN_LOOP.resolve(runtime)?;
        // SAFETY: `static MainLoop Engine.GetMainLoop()`.
        let main_loop = unsafe { runtime.call_returning_handle(get_main_loop, &[]) }?;
        if main_loop.is_null() {
            return Err(Error::NotFound("the scene tree: no main loop runs".into()));
        }
        if !IS_A_TREE.load(Ordering::Relaxed) {
            if !godot_object::handle_is_class(runtime, &main_loop, "SceneTree")? {
                return Err(Error::NotFound(
                    "the scene tree: the game's main loop is another class".into(),
                ));
            }
            IS_A_TREE.store(true, Ordering::Relaxed);
        }
        Ok(Self {
            object: main_loop.into(),
        })
    }

    /// The tree's root, a `Godot.Window`: the parent of the loaded scene and
    /// of the game's autoloads.
    pub fn root(&self) -> Result<Node> {
        let (runtime, tree) = self.receiver()?;
        // SAFETY: `Window SceneTree.GetRoot()`, and a window is a node.
        unsafe { object_from(runtime, &scene_tree::GET_ROOT, tree, &[]) }?
            .map(|object| Node { object })
            .ok_or_else(|| Error::NotFound("the scene tree's root".into()))
    }

    /// The root node of the loaded scene, or `None` while none is (between
    /// two scenes, say).
    pub fn current_scene(&self) -> Result<Option<Node>> {
        let (runtime, tree) = self.receiver()?;
        // SAFETY: `Node SceneTree.get_CurrentScene()`.
        let scene = unsafe { object_from(runtime, &scene_tree::GET_CURRENT_SCENE, tree, &[]) }?;
        Ok(scene.map(|object| Node { object }))
    }
}

object_type! {
    /// A `Godot.Node`, of whatever class derived from it.
    Node, "Godot.Node"
}

impl Node {
    /// The node's name, which is unique among its siblings.
    pub fn name(&self) -> Result<String> {
        let (runtime, node) = self.receiver()?;
        // SAFETY: `StringName Node.get_Name()`.
        let Some(name) = unsafe { object_from(runtime, &node::GET_NAME, node, &[]) }? else {
            return Ok(String::new());
        };
        let to_string = string_name::TO_STRING.resolve(runtime)?;
        // SAFETY: `string StringName.ToString()`, on the name.
        let text = unsafe { runtime.call_on_handle_returning_string(to_string, &name, &[]) }?;
        Ok(text.unwrap_or_default())
    }

    /// The parent, or `None` for the root and for a node outside the tree.
    pub fn parent(&self) -> Result<Option<Node>> {
        let (runtime, node) = self.receiver()?;
        // SAFETY: `Node Node.GetParent()`.
        let parent = unsafe { object_from(runtime, &node::GET_PARENT, node, &[]) }?;
        Ok(parent.map(|object| Node { object }))
    }

    /// How many children the node has, internal ones not counted.
    pub fn child_count(&self) -> Result<i32> {
        let (runtime, node) = self.receiver()?;
        let get_child_count = node::GET_CHILD_COUNT.resolve(runtime)?;
        // GetChildCount(bool includeInternal = false)
        // SAFETY: `int Node.GetChildCount(bool)`.
        Ok(unsafe { runtime.call_on_handle(get_child_count, node, &[0]) }? as i32)
    }

    /// The child at `index`, or `None` when there is none. A negative index
    /// counts from the end: -1 is the last child.
    pub fn child(&self, index: i32) -> Result<Option<Node>> {
        let (runtime, node) = self.receiver()?;
        // GetChild(int idx, bool includeInternal = false)
        let arguments = [u64::from(index as u32), 0];
        // SAFETY: `Node Node.GetChild(int, bool)`.
        let child = unsafe { object_from(runtime, &node::GET_CHILD, node, &arguments) }?;
        Ok(child.map(|object| Node { object }))
    }

    /// The node's children, in order, internal ones left out.
    pub fn children(&self) -> Result<Vec<Node>> {
        let mut children = Vec::new();
        for index in 0..self.child_count()? {
            children.extend(self.child(index)?);
        }
        Ok(children)
    }
}

object_type! {
    /// A `Godot.Texture2D`, of whatever class derived from it.
    Texture2D, "Godot.Texture2D"
}

impl Texture2D {
    /// The texture's pixels, read back from the GPU. An `AtlasTexture` gives
    /// its region of the atlas, without its margin.
    ///
    /// The readback waits for the GPU, so it costs a good part of a frame or
    /// more. The atlases of regions are kept, up to 256 MiB with those used
    /// longest ago dropped first, so reading many regions of one atlas takes a
    /// single readback; where the game changes an atlas's pixels, call
    /// [`clear_atlas_cache`](crate::engine::image::clear_atlas_cache). Other
    /// textures are read back every time.
    ///
    /// ```no_run
    /// use hao_godot::{Texture2D, TextureRgba};
    ///
    /// /// The colour in the middle of an icon.
    /// fn middle(icon: &Texture2D) -> hao_runtime::Result<[u8; 4]> {
    ///     let TextureRgba { width, height, pixels } = icon.read_rgba()?;
    ///     let pixel = (height / 2 * width + width / 2) as usize * 4;
    ///     Ok(pixels[pixel..pixel + 4].try_into().unwrap())
    /// }
    /// ```
    ///
    /// # Errors
    /// The texture has no pixels on the GPU, Godot can't convert them to
    /// RGBA8, or the region reaches outside its atlas.
    pub fn read_rgba(&self) -> Result<TextureRgba> {
        let (runtime, texture) = self.receiver()?;
        texture_readback::read_texture(runtime, texture)
    }
}
