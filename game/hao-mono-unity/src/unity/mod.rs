//! Typed wrappers for common `UnityEngine` types, resolved lazily against the
//! running Mono runtime.
//!
//! Each wrapper is a `#[repr(transparent)]` newtype over a managed object
//! address, made with its `unsafe` `from_addr` (the caller vouches for the
//! address) or returned by another wrapper. Its methods call `UnityEngine`
//! methods bound with [`hao_runtime::bindings!`] (grouped per type) and
//! resolved on first use via the shared
//! [`Binding`](hao_runtime::binding::Binding). The declaring types come from
//! the [`UnityType`] registry rather than raw strings.
//!
//! There is no build-time dependency on any Unity assembly: resolution happens
//! at runtime once the game is running; the wrappers take the
//! [`Runtime`](hao_runtime::Runtime) to call into.
//!
//! Unity's Mono collector doesn't move objects, and it scans attached
//! threads' stacks conservatively, so an address held in a local stays good.
//! One kept between frames (in a `static`, a heap allocation) isn't seen by
//! the collector: keep such an object in an
//! [`ObjectHandle`](hao_runtime::ObjectHandle) instead.

mod component;
mod game_object;
mod object;
mod texture;
mod transform;
mod unity_type;

pub use component::Component;
pub use game_object::GameObject;
pub use object::UnityObject;
pub use texture::{
    crop_top_down, flip_rows, Graphics, Image, Rect, RenderTexture, Sprite, Texture, Texture2D,
    MAX_READBACK_SIDE,
};
pub use transform::Transform;
pub use unity_type::UnityType;

#[cfg(test)]
mod tests {
    //! Smoke tests: the registry and `bindings!` macro resolve to the right
    //! assembly / type / method / arity at compile time, without a live game.

    use super::*;

    #[test]
    fn registry_reports_unity_full_names() {
        assert_eq!(UnityType::Transform.full_name(), "UnityEngine.Transform");
        assert_eq!(UnityType::GameObject.full_name(), "UnityEngine.GameObject");
        assert_eq!(UnityType::Component.full_name(), "UnityEngine.Component");
        assert_eq!(UnityType::Object.full_name(), "UnityEngine.Object");
        assert_eq!(UnityType::Vector3.full_name(), "UnityEngine.Vector3");
        assert_eq!(UnityType::Transform.module(), "UnityEngine.CoreModule");
    }

    #[test]
    fn bindings_name_the_right_methods_and_arity() {
        // Instance property accessors: `this` is not counted in param_count.
        assert_eq!(transform::GET_POSITION.type_name(), "UnityEngine.Transform");
        assert_eq!(transform::GET_POSITION.assembly(), "UnityEngine.CoreModule");
        assert_eq!(transform::GET_POSITION.method_name(), "get_position");
        assert_eq!(transform::GET_POSITION.param_count(), 0);
        assert_eq!(transform::SET_POSITION.method_name(), "set_position");
        assert_eq!(transform::SET_POSITION.param_count(), 1);

        assert_eq!(game_object::SET_ACTIVE.method_name(), "SetActive");
        assert_eq!(game_object::SET_ACTIVE.param_count(), 1);
        assert_eq!(
            component::GET_TRANSFORM.type_name(),
            "UnityEngine.Component"
        );
        assert_eq!(object::GET_NAME.method_name(), "get_name");
        assert_eq!(object::DESTROY.param_count(), 1);
    }

    #[test]
    fn texture_bindings_pick_the_right_overloads() {
        // Arity-unique overloads, checked against UnityEngine.CoreModule.
        assert_eq!(texture::RT_GET_TEMPORARY.param_count(), 3);
        assert_eq!(texture::TEXTURE2D_CTOR.method_name(), ".ctor");
        assert_eq!(texture::TEXTURE2D_CTOR.param_count(), 2);
        assert_eq!(texture::TEXTURE2D_READ_PIXELS.param_count(), 3);
        assert_eq!(texture::SPRITE_GET_RECT.type_name(), "UnityEngine.Sprite");
        // Blit shares its count with Blit(Texture, Material): picked by type.
        assert_eq!(texture::BLIT.type_name(), "UnityEngine.Graphics");
        assert_eq!(texture::BLIT.param_count(), 2);
        assert_eq!(
            texture::BLIT.params(),
            Some(&["UnityEngine.Texture", "UnityEngine.RenderTexture"][..])
        );
        assert_eq!(UnityType::Texture2D.module(), "UnityEngine.CoreModule");
        assert_eq!(UnityType::Rect.full_name(), "UnityEngine.Rect");
    }

    #[test]
    fn wrappers_are_transparent_over_an_address() {
        // SAFETY: no method is called on these.
        assert_eq!(unsafe { Transform::from_addr(0x1234) }.addr(), 0x1234);
        assert_eq!(unsafe { GameObject::from_addr(0) }.addr(), 0);
        assert_eq!(
            std::mem::size_of::<Transform>(),
            std::mem::size_of::<usize>()
        );
    }
}
