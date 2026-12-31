//! Runtime FFI bindings to Trimble SketchUp C API (`SketchUpAPI.framework` on macOS, `SketchUpAPI.dll` on Windows).
//!
//! Dynamically loads the SketchUp C API library at runtime via `libloading`,
//! auto-discovering the newest installed SketchUp version (or `SKETCHUP_API_DLL` /
//! `SKETCHUP_INSTALL_DIR` on Windows, `SKETCHUP_API_FRAMEWORK` on macOS). All struct
//! layouts, enum values, and function signatures match the official SketchUp C API
//! (API 14.0 / SketchUp 2026).

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use std::ffi::{c_char, c_double, c_int, c_long, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Mutex, OnceLock};

use libloading::Library;

// ---- C API Basic & Geometric Structs ----

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct SUColor {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub alpha: u8,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct SUPoint3D {
    pub x: c_double,
    pub y: c_double,
    pub z: c_double,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct SUVector3D {
    pub x: c_double,
    pub y: c_double,
    pub z: c_double,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct SUBoundingBox3D {
    pub min_point: SUPoint3D,
    pub max_point: SUPoint3D,
}

/// Plane equation `a*x + b*y + c*z + d = 0` in inches.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct SUPlane3D {
    pub a: c_double,
    pub b: c_double,
    pub c: c_double,
    pub d: c_double,
}

/// Column-major 4x4 transformation matrix (OpenGL / SketchUp convention).
/// Translation lives in values[12..15], homogeneous divisor in values[15].
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct SUTransformation {
    pub values: [c_double; 16],
}

impl Default for SUTransformation {
    fn default() -> Self {
        Self::identity()
    }
}

impl SUTransformation {
    pub const fn identity() -> Self {
        Self {
            values: [
                1.0, 0.0, 0.0, 0.0, // col 0
                0.0, 1.0, 0.0, 0.0, // col 1
                0.0, 0.0, 1.0, 0.0, // col 2
                0.0, 0.0, 0.0, 1.0, // col 3
            ],
        }
    }

    /// Matrix product `self * other` (column-major).
    pub fn mul(&self, other: &Self) -> Self {
        let a = &self.values;
        let b = &other.values;
        let mut out = [0.0f64; 16];
        for col in 0..4 {
            for row in 0..4 {
                out[col * 4 + row] = a[row] * b[col * 4]
                    + a[4 + row] * b[col * 4 + 1]
                    + a[8 + row] * b[col * 4 + 2]
                    + a[12 + row] * b[col * 4 + 3];
            }
        }
        Self { values: out }
    }

    /// Transform a 3D point (homogeneous division by w).
    pub fn transform_point(&self, p: SUPoint3D) -> SUPoint3D {
        let m = &self.values;
        let x = m[0] * p.x + m[4] * p.y + m[8] * p.z + m[12];
        let y = m[1] * p.x + m[5] * p.y + m[9] * p.z + m[13];
        let z = m[2] * p.x + m[6] * p.y + m[10] * p.z + m[14];
        let w = m[3] * p.x + m[7] * p.y + m[11] * p.z + m[15];
        if w.abs() > 1e-12 && (w - 1.0).abs() > 1e-12 {
            SUPoint3D {
                x: x / w,
                y: y / w,
                z: z / w,
            }
        } else {
            SUPoint3D { x, y, z }
        }
    }

    /// Determinant of the upper-left 3x3 linear block divided by w^3 (sign indicates mirroring).
    pub fn det3(&self) -> f64 {
        let m = &self.values;
        let d = m[0] * (m[5] * m[10] - m[9] * m[6]) - m[4] * (m[1] * m[10] - m[9] * m[2])
            + m[8] * (m[1] * m[6] - m[5] * m[2]);
        let w = if m[15].abs() > 1e-12 { m[15] } else { 1.0 };
        d / (w * w * w)
    }

    /// Transform a surface normal via the cofactor (inverse-transpose) of the upper-left 3x3 block.
    pub fn transform_normal(&self, n: SUVector3D) -> SUVector3D {
        let m = &self.values;
        // Cofactor matrix of column-major 3x3:
        // col0=(m0,m1,m2), col1=(m4,m5,m6), col2=(m8,m9,m10)
        let c00 = m[5] * m[10] - m[9] * m[6];
        let c10 = -(m[4] * m[10] - m[8] * m[6]);
        let c20 = m[4] * m[9] - m[8] * m[5];

        let c01 = -(m[1] * m[10] - m[9] * m[2]);
        let c11 = m[0] * m[10] - m[8] * m[2];
        let c21 = -(m[0] * m[9] - m[8] * m[1]);

        let c02 = m[1] * m[6] - m[5] * m[2];
        let c12 = -(m[0] * m[6] - m[4] * m[2]);
        let c22 = m[0] * m[5] - m[4] * m[1];

        let mut nx = c00 * n.x + c01 * n.y + c02 * n.z;
        let mut ny = c10 * n.x + c11 * n.y + c12 * n.z;
        let mut nz = c20 * n.x + c21 * n.y + c22 * n.z;
        let len = (nx * nx + ny * ny + nz * nz).sqrt();
        if len > 1e-12 {
            nx /= len;
            ny /= len;
            nz /= len;
        }
        // If mirrored (det < 0), cofactor already flips orientation opposite to winding swap;
        // caller flips triangle winding on det < 0, so orient normal consistently.
        if self.det3() < 0.0 {
            nx = -nx;
            ny = -ny;
            nz = -nz;
        }
        SUVector3D {
            x: nx,
            y: ny,
            z: nz,
        }
    }
}

/// Model statistics (`SUEntityType` indices 0..8).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct SUModelStatistics {
    pub entity_counts: [c_int; 8],
}

// ---- Enums ----

pub const SU_ERROR_NONE: c_int = 0;
pub const SU_ERROR_NO_DATA: c_int = 9;
pub const SU_ERROR_MODEL_VERSION: c_int = 13;

pub fn su_error_name(code: c_int) -> &'static str {
    match code {
        0 => "SU_ERROR_NONE",
        1 => "SU_ERROR_NULL_POINTER_INPUT",
        2 => "SU_ERROR_INVALID_INPUT",
        3 => "SU_ERROR_NULL_POINTER_OUTPUT",
        4 => "SU_ERROR_INVALID_OUTPUT",
        5 => "SU_ERROR_OVERWRITE_VALID",
        6 => "SU_ERROR_GENERIC",
        7 => "SU_ERROR_SERIALIZATION",
        8 => "SU_ERROR_OUT_OF_RANGE",
        9 => "SU_ERROR_NO_DATA",
        10 => "SU_ERROR_INSUFFICIENT_SIZE",
        11 => "SU_ERROR_UNKNOWN_EXCEPTION",
        12 => "SU_ERROR_MODEL_INVALID",
        13 => "SU_ERROR_MODEL_VERSION",
        14 => "SU_ERROR_LAYER_LOCKED",
        15 => "SU_ERROR_DUPLICATE",
        16 => "SU_ERROR_PARTIAL_SUCCESS",
        17 => "SU_ERROR_UNSUPPORTED",
        18 => "SU_ERROR_INVALID_ARGUMENT",
        19 => "SU_ERROR_ENTITY_LOCKED",
        20 => "SU_ERROR_INVALID_OPERATION",
        _ => "SU_ERROR_UNKNOWN",
    }
}

pub fn su_units_name(code: c_int) -> &'static str {
    match code {
        0 => "Inches",
        1 => "Feet",
        2 => "Millimeters",
        3 => "Centimeters",
        4 => "Meters",
        _ => "Unknown",
    }
}

pub fn su_material_type_name(code: c_int) -> &'static str {
    match code {
        0 => "Colored",
        1 => "Textured",
        2 => "ColorizedTexture",
        _ => "Unknown",
    }
}

/// Verified empirically against SketchUp 2026 `SketchUpAPI.framework`:
/// SU2018=11, SU2019=12, SU2020=13, SU2021=14 (= SUModelVersion_Current).
#[cfg(test)]
pub use crate::version::parse_model_version;

// ---- Opaque Handle Refs (C `struct { void *ptr; }`) ----

macro_rules! su_ref {
    ($name:ident) => {
        #[repr(C)]
        #[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
        pub struct $name {
            pub ptr: *mut c_void,
        }
        impl Default for $name {
            fn default() -> Self {
                Self {
                    ptr: ptr::null_mut(),
                }
            }
        }
        impl $name {
            pub const fn null() -> Self {
                Self {
                    ptr: ptr::null_mut(),
                }
            }
            pub fn is_valid(&self) -> bool {
                !self.ptr.is_null()
            }
        }
    };
}

su_ref!(SUModelRef);
su_ref!(SUStringRef);
su_ref!(SUEntitiesRef);
su_ref!(SUEntityRef);
su_ref!(SUDrawingElementRef);
su_ref!(SUGroupRef);
su_ref!(SUComponentDefinitionRef);
su_ref!(SUComponentInstanceRef);
su_ref!(SULayerRef);
su_ref!(SULayerFolderRef);
su_ref!(SUMaterialRef);
su_ref!(SUTextureRef);
su_ref!(SUTextureWriterRef);
su_ref!(SUSceneRef);
su_ref!(SUCameraRef);
su_ref!(SUShadowInfoRef);
su_ref!(SUTypedValueRef);
su_ref!(SUFaceRef);
su_ref!(SUEdgeRef);
su_ref!(SUVertexRef);
su_ref!(SUMeshHelperRef);
su_ref!(SUSectionPlaneRef);

// ---- Dynamic Symbol Table ----

pub struct SketchUpApi {
    _lib: Library,
    pub framework_path: PathBuf,
    pub api_major: usize,
    pub api_minor: usize,

    pub SUInitialize: unsafe extern "C" fn(),
    pub SUTerminate: unsafe extern "C" fn(),
    pub SUGetAPIVersion: unsafe extern "C" fn(*mut usize, *mut usize),

    // String
    pub SUStringCreate: unsafe extern "C" fn(*mut SUStringRef) -> c_int,
    pub SUStringRelease: unsafe extern "C" fn(*mut SUStringRef) -> c_int,
    pub SUStringGetUTF8Length: unsafe extern "C" fn(SUStringRef, *mut usize) -> c_int,
    pub SUStringGetUTF8: unsafe extern "C" fn(SUStringRef, usize, *mut c_char, *mut usize) -> c_int,

    // Model
    pub SUModelCreateFromFileWithStatus:
        unsafe extern "C" fn(*mut SUModelRef, *const c_char, *mut c_int) -> c_int,
    pub SUModelRelease: unsafe extern "C" fn(*mut SUModelRef) -> c_int,
    pub SUModelSaveToFileWithVersion:
        unsafe extern "C" fn(SUModelRef, *const c_char, c_int) -> c_int,
    pub SUModelGetVersion:
        unsafe extern "C" fn(SUModelRef, *mut c_int, *mut c_int, *mut c_int) -> c_int,
    pub SUModelGetName: unsafe extern "C" fn(SUModelRef, *mut SUStringRef) -> c_int,
    pub SUModelGetTitle: unsafe extern "C" fn(SUModelRef, *mut SUStringRef) -> c_int,
    pub SUModelGetDescription: unsafe extern "C" fn(SUModelRef, *mut SUStringRef) -> c_int,
    pub SUModelGetUnits: unsafe extern "C" fn(SUModelRef, *mut c_int) -> c_int,
    pub SUModelIsGeoReferenced: unsafe extern "C" fn(SUModelRef, *mut bool) -> c_int,
    pub SUModelGetNorthCorrection: unsafe extern "C" fn(SUModelRef, *mut c_double) -> c_int,
    pub SUModelGetStatistics: unsafe extern "C" fn(SUModelRef, *mut SUModelStatistics) -> c_int,
    pub SUModelGetEntities: unsafe extern "C" fn(SUModelRef, *mut SUEntitiesRef) -> c_int,
    pub SUModelGetCamera: unsafe extern "C" fn(SUModelRef, *mut SUCameraRef) -> c_int,
    pub SUModelGetShadowInfo: unsafe extern "C" fn(SUModelRef, *mut SUShadowInfoRef) -> c_int,
    pub SUModelGetNumScenes: unsafe extern "C" fn(SUModelRef, *mut usize) -> c_int,
    pub SUModelGetScenes:
        unsafe extern "C" fn(SUModelRef, usize, *mut SUSceneRef, *mut usize) -> c_int,
    pub SUModelGetActiveScene: unsafe extern "C" fn(SUModelRef, *mut SUSceneRef) -> c_int,
    pub SUModelGetNumLayers: unsafe extern "C" fn(SUModelRef, *mut usize) -> c_int,
    pub SUModelGetLayers:
        unsafe extern "C" fn(SUModelRef, usize, *mut SULayerRef, *mut usize) -> c_int,
    pub SUModelGetDefaultLayer: unsafe extern "C" fn(SUModelRef, *mut SULayerRef) -> c_int,
    pub SUModelGetNumLayerFolders: unsafe extern "C" fn(SUModelRef, *mut usize) -> c_int,
    pub SUModelGetNumMaterials: unsafe extern "C" fn(SUModelRef, *mut usize) -> c_int,
    pub SUModelGetMaterials:
        unsafe extern "C" fn(SUModelRef, usize, *mut SUMaterialRef, *mut usize) -> c_int,
    pub SUModelGetNumComponentDefinitions: unsafe extern "C" fn(SUModelRef, *mut usize) -> c_int,
    pub SUModelGetComponentDefinitions:
        unsafe extern "C" fn(SUModelRef, usize, *mut SUComponentDefinitionRef, *mut usize) -> c_int,
    pub SUModelGetNumGroupDefinitions: unsafe extern "C" fn(SUModelRef, *mut usize) -> c_int,
    pub SUModelGetNumActiveSectionPlanes:
        Option<unsafe extern "C" fn(SUModelRef, *mut usize) -> c_int>,
    pub SUModelFixErrors: unsafe extern "C" fn(SUModelRef) -> c_int,
    pub SUModelOrientFacesConsistently: Option<unsafe extern "C" fn(SUModelRef, bool) -> c_int>,
    pub SUModelPurgeUnusedLayers: Option<unsafe extern "C" fn(SUModelRef, *mut usize) -> c_int>,
    pub SUModelPurgeEmptyLayerFolders:
        Option<unsafe extern "C" fn(SUModelRef, *mut usize) -> c_int>,
    pub SUModelPurgeUnusedMaterials: Option<unsafe extern "C" fn(SUModelRef) -> c_int>,

    // Entities
    pub SUEntitiesGetBoundingBox:
        unsafe extern "C" fn(SUEntitiesRef, *mut SUBoundingBox3D) -> c_int,
    pub SUEntitiesGetNumGroups: unsafe extern "C" fn(SUEntitiesRef, *mut usize) -> c_int,
    pub SUEntitiesGetGroups:
        unsafe extern "C" fn(SUEntitiesRef, usize, *mut SUGroupRef, *mut usize) -> c_int,
    pub SUEntitiesGetNumInstances: unsafe extern "C" fn(SUEntitiesRef, *mut usize) -> c_int,
    pub SUEntitiesGetInstances: unsafe extern "C" fn(
        SUEntitiesRef,
        usize,
        *mut SUComponentInstanceRef,
        *mut usize,
    ) -> c_int,
    pub SUEntitiesGetNumFaces: unsafe extern "C" fn(SUEntitiesRef, *mut usize) -> c_int,
    pub SUEntitiesGetFaces:
        unsafe extern "C" fn(SUEntitiesRef, usize, *mut SUFaceRef, *mut usize) -> c_int,
    pub SUEntitiesGetNumEdges: unsafe extern "C" fn(SUEntitiesRef, bool, *mut usize) -> c_int,
    pub SUEntitiesGetEdges:
        unsafe extern "C" fn(SUEntitiesRef, bool, usize, *mut SUEdgeRef, *mut usize) -> c_int,
    pub SUEntitiesGetNumSectionPlanes: unsafe extern "C" fn(SUEntitiesRef, *mut usize) -> c_int,
    pub SUEntitiesGetSectionPlanes:
        unsafe extern "C" fn(SUEntitiesRef, usize, *mut SUSectionPlaneRef, *mut usize) -> c_int,

    // Entity & DrawingElement
    pub SUEntityGetID: unsafe extern "C" fn(SUEntityRef, *mut i32) -> c_int,
    pub SUEntityGetPersistentID: unsafe extern "C" fn(SUEntityRef, *mut i64) -> c_int,
    pub SUDrawingElementGetBoundingBox:
        unsafe extern "C" fn(SUDrawingElementRef, *mut SUBoundingBox3D) -> c_int,
    pub SUDrawingElementGetLayer:
        unsafe extern "C" fn(SUDrawingElementRef, *mut SULayerRef) -> c_int,
    pub SUDrawingElementGetMaterial:
        unsafe extern "C" fn(SUDrawingElementRef, *mut SUMaterialRef) -> c_int,
    pub SUDrawingElementGetHidden: unsafe extern "C" fn(SUDrawingElementRef, *mut bool) -> c_int,

    // Group
    pub SUGroupToEntity: unsafe extern "C" fn(SUGroupRef) -> SUEntityRef,
    pub SUGroupToDrawingElement: unsafe extern "C" fn(SUGroupRef) -> SUDrawingElementRef,
    pub SUGroupToComponentInstance: unsafe extern "C" fn(SUGroupRef) -> SUComponentInstanceRef,
    pub SUGroupGetName: unsafe extern "C" fn(SUGroupRef, *mut SUStringRef) -> c_int,
    pub SUGroupGetTransform: unsafe extern "C" fn(SUGroupRef, *mut SUTransformation) -> c_int,
    pub SUGroupGetEntities: unsafe extern "C" fn(SUGroupRef, *mut SUEntitiesRef) -> c_int,
    pub SUGroupGetDefinition:
        unsafe extern "C" fn(SUGroupRef, *mut SUComponentDefinitionRef) -> c_int,

    // ComponentInstance
    pub SUComponentInstanceToEntity: unsafe extern "C" fn(SUComponentInstanceRef) -> SUEntityRef,
    pub SUComponentInstanceToDrawingElement:
        unsafe extern "C" fn(SUComponentInstanceRef) -> SUDrawingElementRef,
    pub SUComponentInstanceGetName:
        unsafe extern "C" fn(SUComponentInstanceRef, *mut SUStringRef) -> c_int,
    pub SUComponentInstanceGetTransform:
        unsafe extern "C" fn(SUComponentInstanceRef, *mut SUTransformation) -> c_int,
    pub SUComponentInstanceGetDefinition:
        unsafe extern "C" fn(SUComponentInstanceRef, *mut SUComponentDefinitionRef) -> c_int,
    pub SUComponentInstanceIsLocked:
        unsafe extern "C" fn(SUComponentInstanceRef, *mut bool) -> c_int,

    // ComponentDefinition
    pub SUComponentDefinitionGetName:
        unsafe extern "C" fn(SUComponentDefinitionRef, *mut SUStringRef) -> c_int,
    pub SUComponentDefinitionGetEntities:
        unsafe extern "C" fn(SUComponentDefinitionRef, *mut SUEntitiesRef) -> c_int,
    pub SUComponentDefinitionGetNumUsedInstances:
        unsafe extern "C" fn(SUComponentDefinitionRef, *mut usize) -> c_int,
    pub SUComponentDefinitionGetNumInstances:
        unsafe extern "C" fn(SUComponentDefinitionRef, *mut usize) -> c_int,
    pub SUComponentDefinitionIsInternal:
        unsafe extern "C" fn(SUComponentDefinitionRef, *mut bool) -> c_int,
    pub SUComponentDefinitionIsManifold:
        Option<unsafe extern "C" fn(SUComponentDefinitionRef, *mut bool) -> c_int>,

    // SectionPlane
    pub SUSectionPlaneToEntity: unsafe extern "C" fn(SUSectionPlaneRef) -> SUEntityRef,
    pub SUSectionPlaneToDrawingElement:
        unsafe extern "C" fn(SUSectionPlaneRef) -> SUDrawingElementRef,
    pub SUSectionPlaneGetName: unsafe extern "C" fn(SUSectionPlaneRef, *mut SUStringRef) -> c_int,
    pub SUSectionPlaneIsActive: unsafe extern "C" fn(SUSectionPlaneRef, *mut bool) -> c_int,
    pub SUSectionPlaneGetPlane: unsafe extern "C" fn(SUSectionPlaneRef, *mut SUPlane3D) -> c_int,

    // Layer & LayerFolder
    pub SULayerGetName: unsafe extern "C" fn(SULayerRef, *mut SUStringRef) -> c_int,
    pub SULayerGetDisplayName: unsafe extern "C" fn(SULayerRef, *mut SUStringRef) -> c_int,
    pub SULayerGetVisibility: unsafe extern "C" fn(SULayerRef, *mut bool) -> c_int,
    pub SULayerGetSceneBehavior:
        Option<unsafe extern "C" fn(SULayerRef, *mut c_int, *mut c_int) -> c_int>,
    pub SULayerGetParentLayerFolder:
        unsafe extern "C" fn(SULayerRef, *mut SULayerFolderRef) -> c_int,
    pub SULayerFolderGetName: unsafe extern "C" fn(SULayerFolderRef, *mut SUStringRef) -> c_int,
    pub SULayerFolderGetVisibility: unsafe extern "C" fn(SULayerFolderRef, *mut bool) -> c_int,
    pub SULayerFolderGetParentLayerFolder:
        unsafe extern "C" fn(SULayerFolderRef, *mut SULayerFolderRef) -> c_int,

    // Material & Texture
    pub SUMaterialGetName: unsafe extern "C" fn(SUMaterialRef, *mut SUStringRef) -> c_int,
    pub SUMaterialGetColor: unsafe extern "C" fn(SUMaterialRef, *mut SUColor) -> c_int,
    pub SUMaterialGetOpacity: unsafe extern "C" fn(SUMaterialRef, *mut c_double) -> c_int,
    pub SUMaterialGetUseOpacity: unsafe extern "C" fn(SUMaterialRef, *mut bool) -> c_int,
    pub SUMaterialGetType: unsafe extern "C" fn(SUMaterialRef, *mut c_int) -> c_int,
    pub SUMaterialGetTexture: unsafe extern "C" fn(SUMaterialRef, *mut SUTextureRef) -> c_int,
    pub SUTextureGetFileName: unsafe extern "C" fn(SUTextureRef, *mut SUStringRef) -> c_int,
    pub SUTextureGetDimensions: unsafe extern "C" fn(
        SUTextureRef,
        *mut usize,
        *mut usize,
        *mut c_double,
        *mut c_double,
    ) -> c_int,
    pub SUTextureWriteOriginalToFile: unsafe extern "C" fn(SUTextureRef, *const c_char) -> c_int,
    pub SUTextureWriteToFile: unsafe extern "C" fn(SUTextureRef, *const c_char) -> c_int,

    // TextureWriter
    pub SUTextureWriterCreate: unsafe extern "C" fn(*mut SUTextureWriterRef) -> c_int,
    pub SUTextureWriterRelease: unsafe extern "C" fn(*mut SUTextureWriterRef) -> c_int,
    pub SUTextureWriterLoadFace:
        unsafe extern "C" fn(SUTextureWriterRef, SUFaceRef, *mut c_long, *mut c_long) -> c_int,

    // Scene & Camera
    pub SUSceneGetName: unsafe extern "C" fn(SUSceneRef, *mut SUStringRef) -> c_int,
    pub SUSceneGetDescription: unsafe extern "C" fn(SUSceneRef, *mut SUStringRef) -> c_int,
    pub SUSceneGetCamera: unsafe extern "C" fn(SUSceneRef, *mut SUCameraRef) -> c_int,
    pub SUSceneGetUseCamera: unsafe extern "C" fn(SUSceneRef, *mut bool) -> c_int,
    pub SUSceneGetUseHiddenLayers: unsafe extern "C" fn(SUSceneRef, *mut bool) -> c_int,
    pub SUSceneGetUseHiddenObjects: unsafe extern "C" fn(SUSceneRef, *mut bool) -> c_int,
    pub SUSceneGetUseHiddenGeometry: Option<unsafe extern "C" fn(SUSceneRef, *mut bool) -> c_int>,
    pub SUSceneGetUseShadowInfo: unsafe extern "C" fn(SUSceneRef, *mut bool) -> c_int,
    pub SUSceneGetShadowInfo:
        Option<unsafe extern "C" fn(SUSceneRef, *mut SUShadowInfoRef) -> c_int>,
    pub SUSceneGetUseSectionPlanes: unsafe extern "C" fn(SUSceneRef, *mut bool) -> c_int,
    pub SUSceneGetUseRenderingOptions: unsafe extern "C" fn(SUSceneRef, *mut bool) -> c_int,
    pub SUSceneGetUseAxes: unsafe extern "C" fn(SUSceneRef, *mut bool) -> c_int,
    pub SUSceneGetNumLayers: unsafe extern "C" fn(SUSceneRef, *mut usize) -> c_int,
    pub SUSceneGetLayers:
        unsafe extern "C" fn(SUSceneRef, usize, *mut SULayerRef, *mut usize) -> c_int,
    pub SUSceneGetNumLayerFolders: Option<unsafe extern "C" fn(SUSceneRef, *mut usize) -> c_int>,
    pub SUSceneGetLayerFolders:
        Option<unsafe extern "C" fn(SUSceneRef, usize, *mut SULayerFolderRef, *mut usize) -> c_int>,
    pub SUSceneGetNumHiddenEntities: unsafe extern "C" fn(SUSceneRef, *mut usize) -> c_int,
    pub SUSceneGetHiddenEntities:
        unsafe extern "C" fn(SUSceneRef, usize, *mut SUEntityRef, *mut usize) -> c_int,

    pub SUCameraGetOrientation:
        unsafe extern "C" fn(SUCameraRef, *mut SUPoint3D, *mut SUPoint3D, *mut SUVector3D) -> c_int,
    pub SUCameraGetPerspective: unsafe extern "C" fn(SUCameraRef, *mut bool) -> c_int,
    pub SUCameraGetPerspectiveFrustumFOV: unsafe extern "C" fn(SUCameraRef, *mut c_double) -> c_int,
    pub SUCameraGetFOVIsHeight: unsafe extern "C" fn(SUCameraRef, *mut bool) -> c_int,
    pub SUCameraGetOrthographicFrustumHeight:
        unsafe extern "C" fn(SUCameraRef, *mut c_double) -> c_int,
    pub SUCameraGetAspectRatio: unsafe extern "C" fn(SUCameraRef, *mut c_double) -> c_int,
    pub SUCameraGet2D: unsafe extern "C" fn(SUCameraRef, *mut bool) -> c_int,

    // ShadowInfo & TypedValue
    pub SUShadowInfoGetNumKeys: unsafe extern "C" fn(SUShadowInfoRef, *mut usize) -> c_int,
    pub SUShadowInfoGetKeys:
        unsafe extern "C" fn(SUShadowInfoRef, usize, *mut SUStringRef, *mut usize) -> c_int,
    pub SUShadowInfoGetValue:
        unsafe extern "C" fn(SUShadowInfoRef, *const c_char, *mut SUTypedValueRef) -> c_int,
    pub SUTypedValueCreate: unsafe extern "C" fn(*mut SUTypedValueRef) -> c_int,
    pub SUTypedValueRelease: unsafe extern "C" fn(*mut SUTypedValueRef) -> c_int,
    pub SUTypedValueGetType: unsafe extern "C" fn(SUTypedValueRef, *mut c_int) -> c_int,
    pub SUTypedValueGetInt32: unsafe extern "C" fn(SUTypedValueRef, *mut i32) -> c_int,
    pub SUTypedValueGetDouble: unsafe extern "C" fn(SUTypedValueRef, *mut c_double) -> c_int,
    pub SUTypedValueGetBool: unsafe extern "C" fn(SUTypedValueRef, *mut bool) -> c_int,
    pub SUTypedValueGetTime: unsafe extern "C" fn(SUTypedValueRef, *mut i64) -> c_int,
    pub SUTypedValueGetString: unsafe extern "C" fn(SUTypedValueRef, *mut SUStringRef) -> c_int,
    pub SUTypedValueGetVector3d: unsafe extern "C" fn(SUTypedValueRef, *mut c_double) -> c_int,

    // Face, Edge, MeshHelper
    pub SUFaceToEntity: unsafe extern "C" fn(SUFaceRef) -> SUEntityRef,
    pub SUFaceToDrawingElement: unsafe extern "C" fn(SUFaceRef) -> SUDrawingElementRef,
    pub SUFaceGetFrontMaterial: unsafe extern "C" fn(SUFaceRef, *mut SUMaterialRef) -> c_int,
    pub SUFaceGetBackMaterial: unsafe extern "C" fn(SUFaceRef, *mut SUMaterialRef) -> c_int,
    pub SUFaceGetNormal: unsafe extern "C" fn(SUFaceRef, *mut SUVector3D) -> c_int,
    pub SUFaceIsFrontMaterialAffine: unsafe extern "C" fn(SUFaceRef, *mut bool) -> c_int,
    pub SUFaceIsBackMaterialAffine: unsafe extern "C" fn(SUFaceRef, *mut bool) -> c_int,

    pub SUEdgeToEntity: unsafe extern "C" fn(SUEdgeRef) -> SUEntityRef,
    pub SUEdgeToDrawingElement: unsafe extern "C" fn(SUEdgeRef) -> SUDrawingElementRef,

    pub SUMeshHelperCreate: unsafe extern "C" fn(*mut SUMeshHelperRef, SUFaceRef) -> c_int,
    pub SUMeshHelperCreateWithTextureWriter:
        unsafe extern "C" fn(*mut SUMeshHelperRef, SUFaceRef, SUTextureWriterRef) -> c_int,
    pub SUMeshHelperRelease: unsafe extern "C" fn(*mut SUMeshHelperRef) -> c_int,
    pub SUMeshHelperGetNumTriangles: unsafe extern "C" fn(SUMeshHelperRef, *mut usize) -> c_int,
    pub SUMeshHelperGetNumVertices: unsafe extern "C" fn(SUMeshHelperRef, *mut usize) -> c_int,
    pub SUMeshHelperGetVertexIndices:
        unsafe extern "C" fn(SUMeshHelperRef, usize, *mut usize, *mut usize) -> c_int,
    pub SUMeshHelperGetVertices:
        unsafe extern "C" fn(SUMeshHelperRef, usize, *mut SUPoint3D, *mut usize) -> c_int,
    pub SUMeshHelperGetFrontSTQCoords:
        unsafe extern "C" fn(SUMeshHelperRef, usize, *mut SUPoint3D, *mut usize) -> c_int,
    pub SUMeshHelperGetBackSTQCoords:
        unsafe extern "C" fn(SUMeshHelperRef, usize, *mut SUPoint3D, *mut usize) -> c_int,
    pub SUMeshHelperGetNormals:
        unsafe extern "C" fn(SUMeshHelperRef, usize, *mut SUVector3D, *mut usize) -> c_int,
}

// SketchUpAPI functions are invoked synchronously from our single-threaded MCP loop.
unsafe impl Send for SketchUpApi {}
unsafe impl Sync for SketchUpApi {}

static API_INSTANCE: OnceLock<Result<SketchUpApi, String>> = OnceLock::new();

/// Full POSIX file identity used to detect both rename-replace (inode change)
/// and in-place overwrite with restored mtime (ctime change).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileIdentity {
    pub canonical_path: PathBuf,
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime_ns: i128,
    pub ctime_ns: i128,
}

#[cfg(windows)]
fn win_change_time_from_handle(handle: windows_sys::Win32::Foundation::HANDLE) -> Option<i64> {
    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO,
    };
    let mut info: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            (&mut info as *mut FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok != 0 && info.ChangeTime != 0 {
        Some(info.ChangeTime)
    } else {
        None
    }
}

#[cfg(windows)]
fn win_change_time_from_path(path: &Path) -> Option<i64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return None;
    }
    let ct = win_change_time_from_handle(handle);
    unsafe { CloseHandle(handle) };
    ct
}

impl FileIdentity {
    fn from_stat_parts(
        canonical_path: PathBuf,
        st: crate::win_fs::FileStat,
        #[cfg(windows)] change_time: Option<i64>,
    ) -> Self {
        #[cfg(unix)]
        let (mtime_ns, ctime_ns) = (
            (st.mtime.0 as i128) * 1_000_000_000i128 + (st.mtime.1 as i128),
            (st.ctime.0 as i128) * 1_000_000_000i128 + (st.ctime.1 as i128),
        );
        #[cfg(windows)]
        let (mtime_ns, ctime_ns) = (
            (st.mtime.0 as i128) * 100i128,
            (change_time.unwrap_or(st.ctime.0) as i128) * 100i128,
        );
        Self {
            canonical_path,
            dev: st.id.0,
            ino: st.id.1,
            size: st.size,
            mtime_ns,
            ctime_ns,
        }
    }

    pub fn from_file(canonical_path: PathBuf, file: &std::fs::File) -> Result<Self, String> {
        let st = crate::win_fs::stat_file(file)
            .map_err(|e| format!("Failed to fstat '{}': {e}", canonical_path.display()))?;
        #[cfg(windows)]
        let change_time = {
            use std::os::windows::io::AsRawHandle;
            win_change_time_from_handle(
                file.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE
            )
        };
        Ok(Self::from_stat_parts(
            canonical_path,
            st,
            #[cfg(windows)]
            change_time,
        ))
    }

    pub fn from_path(path: &Path) -> Result<Self, String> {
        let raw = path.to_string_lossy();
        if crate::win_fs::is_dir_like_path(&raw) {
            return Err(format!("Path '{}' is not a regular file", path.display()));
        }
        let canon = crate::headless::canonicalize_strict(path)
            .map_err(|e| format!("Failed to canonicalize '{}': {e}", path.display()))?;
        let meta = std::fs::metadata(&canon)
            .map_err(|e| format!("Failed to stat '{}': {e}", canon.display()))?;
        if !meta.is_file() {
            return Err(format!("Path '{}' is not a regular file", path.display()));
        }
        let st = crate::win_fs::stat_path(&canon)
            .map_err(|e| format!("Failed to stat '{}': {e}", canon.display()))?;
        #[cfg(windows)]
        let change_time = win_change_time_from_path(&canon);
        Ok(Self::from_stat_parts(
            canon,
            st,
            #[cfg(windows)]
            change_time,
        ))
    }
}

/// Pure cache-hit predicate:
/// - `force_fresh` (e.g. `bypass_cache=true` or container `audit.ok=false`) NEVER hits cache.
/// - POSIX `FileIdentity` (`canonical_path`, `dev`, `ino`, `size`, `mtime_ns`, `ctime_ns`) MUST match.
/// - Whenever `required_sha256` is `Some(hash)`, the cached entry MUST already hold `Some(hash)`
///   (entries warmed earlier by non-hashing queries such as `scenes` hold `None` and NEVER
///   satisfy formal `skp_headless_info` verification without reopening).
pub fn cache_entry_matches(
    cached_identity: &FileIdentity,
    cached_sha256: Option<&str>,
    current_identity: &FileIdentity,
    required_sha256: Option<&str>,
    force_fresh: bool,
) -> bool {
    if force_fresh {
        return false;
    }
    if cached_identity != current_identity {
        return false;
    }
    if let Some(req) = required_sha256 {
        if cached_sha256 != Some(req) {
            return false;
        }
    }
    true
}

#[derive(Copy, Clone, Debug)]
pub struct CacheLookup<'a> {
    pub expected_identity: Option<&'a FileIdentity>,
    pub required_sha256: Option<&'a str>,
    pub force_fresh: bool,
    pub allow_cache_store: bool,
}

#[derive(Debug)]
pub enum CacheLoadError {
    Io(String),
    ChangedDuringLoad(String),
    SdkOpenFailed(String),
    Callback(String),
}

impl CacheLoadError {
    pub fn into_string(self) -> String {
        match self {
            Self::Io(s)
            | Self::ChangedDuringLoad(s)
            | Self::SdkOpenFailed(s)
            | Self::Callback(s) => s,
        }
    }
}

struct CachedModel {
    identity: FileIdentity,
    sha256: Option<String>,
    model: SUModelRef,
    load_status: c_int,
}

// Accessed only through MODEL_CACHE Mutex on our single-threaded MCP loop.
unsafe impl Send for CachedModel {}

static MODEL_CACHE: Mutex<Option<CachedModel>> = Mutex::new(None);

#[cfg(not(windows))]
pub fn discover_framework_path() -> Result<PathBuf, String> {
    if let Ok(explicit) = std::env::var("SKETCHUP_API_FRAMEWORK") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Ok(p);
        }
        let nested = p.join("SketchUpAPI");
        if nested.is_file() {
            return Ok(nested);
        }
        return Err(format!(
            "SKETCHUP_API_FRAMEWORK points to missing path: {}",
            p.display()
        ));
    }

    // Search /Applications/SketchUp YYYY in descending year order.
    let mut candidates: Vec<(u32, PathBuf)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir("/Applications") {
        for entry in rd.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if let Some(rest) = s.strip_prefix("SketchUp ") {
                if let Ok(year) = rest.parse::<u32>() {
                    let fw = entry
                        .path()
                        .join("SketchUp.app/Contents/Frameworks/SketchUpAPI.framework/SketchUpAPI");
                    if fw.is_file() {
                        candidates.push((year, fw));
                    }
                }
            }
        }
    }
    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
    if let Some((_, best)) = candidates.into_iter().next() {
        return Ok(best);
    }

    let fallback = Path::new("/Library/Frameworks/SketchUpAPI.framework/SketchUpAPI");
    if fallback.is_file() {
        return Ok(fallback.to_path_buf());
    }

    Err("Could not locate SketchUpAPI.framework under /Applications/SketchUp YYYY or /Library/Frameworks. Install SketchUp or set SKETCHUP_API_FRAMEWORK.".to_string())
}

#[cfg(windows)]
fn extract_trailing_year(name: &str) -> u32 {
    name.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .last()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0)
}

#[cfg(windows)]
fn discover_framework_path_with(
    api_dll: Option<&str>,
    install_dir: Option<&str>,
    program_files: &Path,
    local_app_data: Option<&Path>,
) -> Result<PathBuf, String> {
    // 1. Explicit SKETCHUP_API_DLL env var (file path or directory containing SketchUpAPI.dll).
    if let Some(trimmed) = api_dll.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(trimmed);
        if p.is_file() {
            return Ok(p);
        }
        let nested = p.join("SketchUpAPI.dll");
        if nested.is_file() {
            return Ok(nested);
        }
        return Err(format!(
            "SKETCHUP_API_DLL points to missing path: {}",
            p.display()
        ));
    }

    // 2. Explicit SKETCHUP_INSTALL_DIR env var.
    if let Some(trimmed) = install_dir.map(str::trim).filter(|s| !s.is_empty()) {
        let base = PathBuf::from(trimmed);
        if base.is_file() {
            return Ok(base);
        }
        for cand in [
            base.join("SketchUpAPI.dll"),
            base.join("SketchUp").join("SketchUpAPI.dll"),
        ] {
            if cand.is_file() {
                return Ok(cand);
            }
        }
        return Err(format!(
            "SKETCHUP_INSTALL_DIR does not contain SketchUpAPI.dll: {}",
            base.display()
        ));
    }

    // 3 & 4. %ProgramFiles%\SketchUp\SketchUp *\SketchUpAPI.dll
    //     -> %ProgramFiles%\SketchUp\SketchUp *\SketchUp\SketchUpAPI.dll
    let pf_su = program_files.join("SketchUp");
    if let Ok(rd) = std::fs::read_dir(&pf_su) {
        let mut dirs: Vec<(u32, String, PathBuf)> = Vec::new();
        for entry in rd.flatten() {
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.to_ascii_lowercase().starts_with("sketchup ") {
                let year = extract_trailing_year(&name);
                dirs.push((year, name.to_ascii_lowercase(), entry.path()));
            }
        }
        dirs.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        for (_, _, dir) in &dirs {
            let direct = dir.join("SketchUpAPI.dll");
            if direct.is_file() {
                return Ok(direct);
            }
        }
        for (_, _, dir) in &dirs {
            let nested = dir.join("SketchUp").join("SketchUpAPI.dll");
            if nested.is_file() {
                return Ok(nested);
            }
        }
    }

    // 5. %LOCALAPPDATA%\Programs\SketchUp\*\SketchUpAPI.dll
    if let Some(local) = local_app_data {
        let local_su = local.join("Programs").join("SketchUp");
        if let Ok(rd) = std::fs::read_dir(&local_su) {
            let mut dirs: Vec<(u32, String, PathBuf)> = Vec::new();
            for entry in rd.flatten() {
                if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let year = extract_trailing_year(&name);
                dirs.push((year, name.to_ascii_lowercase(), entry.path()));
            }
            dirs.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            for (_, _, dir) in &dirs {
                let direct = dir.join("SketchUpAPI.dll");
                if direct.is_file() {
                    return Ok(direct);
                }
            }
            for (_, _, dir) in &dirs {
                let nested = dir.join("SketchUp").join("SketchUpAPI.dll");
                if nested.is_file() {
                    return Ok(nested);
                }
            }
        }
    }

    Err(
        "Could not locate SketchUpAPI.dll under %ProgramFiles%\\SketchUp\\SketchUp * or %LOCALAPPDATA%\\Programs\\SketchUp\\*. Install SketchUp or set SKETCHUP_API_DLL / SKETCHUP_INSTALL_DIR."
            .to_string(),
    )
}

#[cfg(windows)]
pub fn discover_framework_path() -> Result<PathBuf, String> {
    let api_dll = std::env::var("SKETCHUP_API_DLL").ok();
    let install_dir = std::env::var("SKETCHUP_INSTALL_DIR").ok();
    let program_files = std::env::var_os("ProgramFiles")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    discover_framework_path_with(
        api_dll.as_deref(),
        install_dir.as_deref(),
        &program_files,
        local_app_data.as_deref(),
    )
}

#[cfg(all(test, windows))]
mod win_tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn windows_dll_discovery_search_order() {
        let td = TempDir::new().unwrap();
        let pf = td.path().join("ProgramFiles");
        let local = td.path().join("LocalAppData");
        let explicit_dir = td.path().join("CustomSU");
        let install_dir = td.path().join("InstallSU");

        // LocalAppData fallback
        let local_dll = local.join("Programs/SketchUp/SketchUp 2024/SketchUpAPI.dll");
        std::fs::create_dir_all(local_dll.parent().unwrap()).unwrap();
        std::fs::write(&local_dll, b"dll").unwrap();
        assert_eq!(
            discover_framework_path_with(None, None, &pf, Some(&local)).unwrap(),
            local_dll
        );

        // ProgramFiles nested beats LocalAppData
        let pf_nested = pf.join("SketchUp/SketchUp 2025/SketchUp/SketchUpAPI.dll");
        std::fs::create_dir_all(pf_nested.parent().unwrap()).unwrap();
        std::fs::write(&pf_nested, b"dll").unwrap();
        assert_eq!(
            discover_framework_path_with(None, None, &pf, Some(&local)).unwrap(),
            pf_nested
        );

        // ProgramFiles direct beats nested
        let pf_direct = pf.join("SketchUp/SketchUp 2026/SketchUpAPI.dll");
        std::fs::create_dir_all(pf_direct.parent().unwrap()).unwrap();
        std::fs::write(&pf_direct, b"dll").unwrap();
        assert_eq!(
            discover_framework_path_with(None, None, &pf, Some(&local)).unwrap(),
            pf_direct
        );

        // SKETCHUP_INSTALL_DIR beats ProgramFiles
        let inst_dll = install_dir.join("SketchUpAPI.dll");
        std::fs::create_dir_all(&install_dir).unwrap();
        std::fs::write(&inst_dll, b"dll").unwrap();
        assert_eq!(
            discover_framework_path_with(
                None,
                Some(install_dir.to_str().unwrap()),
                &pf,
                Some(&local),
            )
            .unwrap(),
            inst_dll
        );

        // SKETCHUP_API_DLL beats SKETCHUP_INSTALL_DIR
        let exp_dll = explicit_dir.join("SketchUpAPI.dll");
        std::fs::create_dir_all(&explicit_dir).unwrap();
        std::fs::write(&exp_dll, b"dll").unwrap();
        assert_eq!(
            discover_framework_path_with(
                Some(exp_dll.to_str().unwrap()),
                Some(install_dir.to_str().unwrap()),
                &pf,
                Some(&local),
            )
            .unwrap(),
            exp_dll
        );
    }
}

macro_rules! load_sym {
    ($lib:expr, $name:ident) => {{
        let sym = $lib
            .get(concat!(stringify!($name), "\0").as_bytes())
            .map_err(|e| format!("Missing symbol {}: {e}", stringify!($name)))?;
        *sym
    }};
}

macro_rules! load_opt_sym {
    ($lib:expr, $name:ident) => {{
        $lib.get(concat!(stringify!($name), "\0").as_bytes())
            .ok()
            .map(|sym| *sym)
    }};
}

impl SketchUpApi {
    fn load() -> Result<Self, String> {
        let framework_path = discover_framework_path()?;
        unsafe {
            #[cfg(windows)]
            let lib = {
                const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
                const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u32 = 0x0000_1000;
                libloading::os::windows::Library::load_with_flags(
                    &framework_path,
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
                )
                .map(Library::from)
                .or_else(|_| Library::new(&framework_path))
                .map_err(|e| format!("Failed to load {}: {e}", framework_path.display()))?
            };
            #[cfg(not(windows))]
            let lib = Library::new(&framework_path)
                .map_err(|e| format!("Failed to dlopen {}: {e}", framework_path.display()))?;

            let api = Self {
                SUInitialize: load_sym!(lib, SUInitialize),
                SUTerminate: load_sym!(lib, SUTerminate),
                SUGetAPIVersion: load_sym!(lib, SUGetAPIVersion),

                SUStringCreate: load_sym!(lib, SUStringCreate),
                SUStringRelease: load_sym!(lib, SUStringRelease),
                SUStringGetUTF8Length: load_sym!(lib, SUStringGetUTF8Length),
                SUStringGetUTF8: load_sym!(lib, SUStringGetUTF8),

                SUModelCreateFromFileWithStatus: load_sym!(lib, SUModelCreateFromFileWithStatus),
                SUModelRelease: load_sym!(lib, SUModelRelease),
                SUModelSaveToFileWithVersion: load_sym!(lib, SUModelSaveToFileWithVersion),
                SUModelGetVersion: load_sym!(lib, SUModelGetVersion),
                SUModelGetName: load_sym!(lib, SUModelGetName),
                SUModelGetTitle: load_sym!(lib, SUModelGetTitle),
                SUModelGetDescription: load_sym!(lib, SUModelGetDescription),
                SUModelGetUnits: load_sym!(lib, SUModelGetUnits),
                SUModelIsGeoReferenced: load_sym!(lib, SUModelIsGeoReferenced),
                SUModelGetNorthCorrection: load_sym!(lib, SUModelGetNorthCorrection),
                SUModelGetStatistics: load_sym!(lib, SUModelGetStatistics),
                SUModelGetEntities: load_sym!(lib, SUModelGetEntities),
                SUModelGetCamera: load_sym!(lib, SUModelGetCamera),
                SUModelGetShadowInfo: load_sym!(lib, SUModelGetShadowInfo),
                SUModelGetNumScenes: load_sym!(lib, SUModelGetNumScenes),
                SUModelGetScenes: load_sym!(lib, SUModelGetScenes),
                SUModelGetActiveScene: load_sym!(lib, SUModelGetActiveScene),
                SUModelGetNumLayers: load_sym!(lib, SUModelGetNumLayers),
                SUModelGetLayers: load_sym!(lib, SUModelGetLayers),
                SUModelGetDefaultLayer: load_sym!(lib, SUModelGetDefaultLayer),
                SUModelGetNumLayerFolders: load_sym!(lib, SUModelGetNumLayerFolders),
                SUModelGetNumMaterials: load_sym!(lib, SUModelGetNumMaterials),
                SUModelGetMaterials: load_sym!(lib, SUModelGetMaterials),
                SUModelGetNumComponentDefinitions: load_sym!(
                    lib,
                    SUModelGetNumComponentDefinitions
                ),
                SUModelGetComponentDefinitions: load_sym!(lib, SUModelGetComponentDefinitions),
                SUModelGetNumGroupDefinitions: load_sym!(lib, SUModelGetNumGroupDefinitions),
                SUModelGetNumActiveSectionPlanes: load_opt_sym!(
                    lib,
                    SUModelGetNumActiveSectionPlanes
                ),
                SUModelFixErrors: load_sym!(lib, SUModelFixErrors),
                SUModelOrientFacesConsistently: load_opt_sym!(lib, SUModelOrientFacesConsistently),
                SUModelPurgeUnusedLayers: load_opt_sym!(lib, SUModelPurgeUnusedLayers),
                SUModelPurgeEmptyLayerFolders: load_opt_sym!(lib, SUModelPurgeEmptyLayerFolders),
                SUModelPurgeUnusedMaterials: load_opt_sym!(lib, SUModelPurgeUnusedMaterials),

                SUEntitiesGetBoundingBox: load_sym!(lib, SUEntitiesGetBoundingBox),
                SUEntitiesGetNumGroups: load_sym!(lib, SUEntitiesGetNumGroups),
                SUEntitiesGetGroups: load_sym!(lib, SUEntitiesGetGroups),
                SUEntitiesGetNumInstances: load_sym!(lib, SUEntitiesGetNumInstances),
                SUEntitiesGetInstances: load_sym!(lib, SUEntitiesGetInstances),
                SUEntitiesGetNumFaces: load_sym!(lib, SUEntitiesGetNumFaces),
                SUEntitiesGetFaces: load_sym!(lib, SUEntitiesGetFaces),
                SUEntitiesGetNumEdges: load_sym!(lib, SUEntitiesGetNumEdges),
                SUEntitiesGetEdges: load_sym!(lib, SUEntitiesGetEdges),
                SUEntitiesGetNumSectionPlanes: load_sym!(lib, SUEntitiesGetNumSectionPlanes),
                SUEntitiesGetSectionPlanes: load_sym!(lib, SUEntitiesGetSectionPlanes),

                SUEntityGetID: load_sym!(lib, SUEntityGetID),
                SUEntityGetPersistentID: load_sym!(lib, SUEntityGetPersistentID),
                SUDrawingElementGetBoundingBox: load_sym!(lib, SUDrawingElementGetBoundingBox),
                SUDrawingElementGetLayer: load_sym!(lib, SUDrawingElementGetLayer),
                SUDrawingElementGetMaterial: load_sym!(lib, SUDrawingElementGetMaterial),
                SUDrawingElementGetHidden: load_sym!(lib, SUDrawingElementGetHidden),

                SUGroupToEntity: load_sym!(lib, SUGroupToEntity),
                SUGroupToDrawingElement: load_sym!(lib, SUGroupToDrawingElement),
                SUGroupToComponentInstance: load_sym!(lib, SUGroupToComponentInstance),
                SUGroupGetName: load_sym!(lib, SUGroupGetName),
                SUGroupGetTransform: load_sym!(lib, SUGroupGetTransform),
                SUGroupGetEntities: load_sym!(lib, SUGroupGetEntities),
                SUGroupGetDefinition: load_sym!(lib, SUGroupGetDefinition),

                SUComponentInstanceToEntity: load_sym!(lib, SUComponentInstanceToEntity),
                SUComponentInstanceToDrawingElement: load_sym!(
                    lib,
                    SUComponentInstanceToDrawingElement
                ),
                SUComponentInstanceGetName: load_sym!(lib, SUComponentInstanceGetName),
                SUComponentInstanceGetTransform: load_sym!(lib, SUComponentInstanceGetTransform),
                SUComponentInstanceGetDefinition: load_sym!(lib, SUComponentInstanceGetDefinition),
                SUComponentInstanceIsLocked: load_sym!(lib, SUComponentInstanceIsLocked),

                SUComponentDefinitionGetName: load_sym!(lib, SUComponentDefinitionGetName),
                SUComponentDefinitionGetEntities: load_sym!(lib, SUComponentDefinitionGetEntities),
                SUComponentDefinitionGetNumUsedInstances: load_sym!(
                    lib,
                    SUComponentDefinitionGetNumUsedInstances
                ),
                SUComponentDefinitionGetNumInstances: load_sym!(
                    lib,
                    SUComponentDefinitionGetNumInstances
                ),
                SUComponentDefinitionIsInternal: load_sym!(lib, SUComponentDefinitionIsInternal),
                SUComponentDefinitionIsManifold: load_opt_sym!(
                    lib,
                    SUComponentDefinitionIsManifold
                ),

                SUSectionPlaneToEntity: load_sym!(lib, SUSectionPlaneToEntity),
                SUSectionPlaneToDrawingElement: load_sym!(lib, SUSectionPlaneToDrawingElement),
                SUSectionPlaneGetName: load_sym!(lib, SUSectionPlaneGetName),
                SUSectionPlaneIsActive: load_sym!(lib, SUSectionPlaneIsActive),
                SUSectionPlaneGetPlane: load_sym!(lib, SUSectionPlaneGetPlane),

                SULayerGetName: load_sym!(lib, SULayerGetName),
                SULayerGetDisplayName: load_sym!(lib, SULayerGetDisplayName),
                SULayerGetVisibility: load_sym!(lib, SULayerGetVisibility),
                SULayerGetSceneBehavior: load_opt_sym!(lib, SULayerGetSceneBehavior),
                SULayerGetParentLayerFolder: load_sym!(lib, SULayerGetParentLayerFolder),
                SULayerFolderGetName: load_sym!(lib, SULayerFolderGetName),
                SULayerFolderGetVisibility: load_sym!(lib, SULayerFolderGetVisibility),
                SULayerFolderGetParentLayerFolder: load_sym!(
                    lib,
                    SULayerFolderGetParentLayerFolder
                ),

                SUMaterialGetName: load_sym!(lib, SUMaterialGetName),
                SUMaterialGetColor: load_sym!(lib, SUMaterialGetColor),
                SUMaterialGetOpacity: load_sym!(lib, SUMaterialGetOpacity),
                SUMaterialGetUseOpacity: load_sym!(lib, SUMaterialGetUseOpacity),
                SUMaterialGetType: load_sym!(lib, SUMaterialGetType),
                SUMaterialGetTexture: load_sym!(lib, SUMaterialGetTexture),
                SUTextureGetFileName: load_sym!(lib, SUTextureGetFileName),
                SUTextureGetDimensions: load_sym!(lib, SUTextureGetDimensions),
                SUTextureWriteOriginalToFile: load_sym!(lib, SUTextureWriteOriginalToFile),
                SUTextureWriteToFile: load_sym!(lib, SUTextureWriteToFile),

                SUTextureWriterCreate: load_sym!(lib, SUTextureWriterCreate),
                SUTextureWriterRelease: load_sym!(lib, SUTextureWriterRelease),
                SUTextureWriterLoadFace: load_sym!(lib, SUTextureWriterLoadFace),

                SUSceneGetName: load_sym!(lib, SUSceneGetName),
                SUSceneGetDescription: load_sym!(lib, SUSceneGetDescription),
                SUSceneGetCamera: load_sym!(lib, SUSceneGetCamera),
                SUSceneGetUseCamera: load_sym!(lib, SUSceneGetUseCamera),
                SUSceneGetUseHiddenLayers: load_sym!(lib, SUSceneGetUseHiddenLayers),
                SUSceneGetUseHiddenObjects: load_sym!(lib, SUSceneGetUseHiddenObjects),
                SUSceneGetUseHiddenGeometry: load_opt_sym!(lib, SUSceneGetUseHiddenGeometry),
                SUSceneGetUseShadowInfo: load_sym!(lib, SUSceneGetUseShadowInfo),
                SUSceneGetShadowInfo: load_opt_sym!(lib, SUSceneGetShadowInfo),
                SUSceneGetUseSectionPlanes: load_sym!(lib, SUSceneGetUseSectionPlanes),
                SUSceneGetUseRenderingOptions: load_sym!(lib, SUSceneGetUseRenderingOptions),
                SUSceneGetUseAxes: load_sym!(lib, SUSceneGetUseAxes),
                SUSceneGetNumLayers: load_sym!(lib, SUSceneGetNumLayers),
                SUSceneGetLayers: load_sym!(lib, SUSceneGetLayers),
                SUSceneGetNumLayerFolders: load_opt_sym!(lib, SUSceneGetNumLayerFolders),
                SUSceneGetLayerFolders: load_opt_sym!(lib, SUSceneGetLayerFolders),
                SUSceneGetNumHiddenEntities: load_sym!(lib, SUSceneGetNumHiddenEntities),
                SUSceneGetHiddenEntities: load_sym!(lib, SUSceneGetHiddenEntities),

                SUCameraGetOrientation: load_sym!(lib, SUCameraGetOrientation),
                SUCameraGetPerspective: load_sym!(lib, SUCameraGetPerspective),
                SUCameraGetPerspectiveFrustumFOV: load_sym!(lib, SUCameraGetPerspectiveFrustumFOV),
                SUCameraGetFOVIsHeight: load_sym!(lib, SUCameraGetFOVIsHeight),
                SUCameraGetOrthographicFrustumHeight: load_sym!(
                    lib,
                    SUCameraGetOrthographicFrustumHeight
                ),
                SUCameraGetAspectRatio: load_sym!(lib, SUCameraGetAspectRatio),
                SUCameraGet2D: load_sym!(lib, SUCameraGet2D),

                SUShadowInfoGetNumKeys: load_sym!(lib, SUShadowInfoGetNumKeys),
                SUShadowInfoGetKeys: load_sym!(lib, SUShadowInfoGetKeys),
                SUShadowInfoGetValue: load_sym!(lib, SUShadowInfoGetValue),
                SUTypedValueCreate: load_sym!(lib, SUTypedValueCreate),
                SUTypedValueRelease: load_sym!(lib, SUTypedValueRelease),
                SUTypedValueGetType: load_sym!(lib, SUTypedValueGetType),
                SUTypedValueGetInt32: load_sym!(lib, SUTypedValueGetInt32),
                SUTypedValueGetDouble: load_sym!(lib, SUTypedValueGetDouble),
                SUTypedValueGetBool: load_sym!(lib, SUTypedValueGetBool),
                SUTypedValueGetTime: load_sym!(lib, SUTypedValueGetTime),
                SUTypedValueGetString: load_sym!(lib, SUTypedValueGetString),
                SUTypedValueGetVector3d: load_sym!(lib, SUTypedValueGetVector3d),

                SUFaceToEntity: load_sym!(lib, SUFaceToEntity),
                SUFaceToDrawingElement: load_sym!(lib, SUFaceToDrawingElement),
                SUFaceGetFrontMaterial: load_sym!(lib, SUFaceGetFrontMaterial),
                SUFaceGetBackMaterial: load_sym!(lib, SUFaceGetBackMaterial),
                SUFaceGetNormal: load_sym!(lib, SUFaceGetNormal),
                SUFaceIsFrontMaterialAffine: load_sym!(lib, SUFaceIsFrontMaterialAffine),
                SUFaceIsBackMaterialAffine: load_sym!(lib, SUFaceIsBackMaterialAffine),

                SUEdgeToEntity: load_sym!(lib, SUEdgeToEntity),
                SUEdgeToDrawingElement: load_sym!(lib, SUEdgeToDrawingElement),

                SUMeshHelperCreate: load_sym!(lib, SUMeshHelperCreate),
                SUMeshHelperCreateWithTextureWriter: load_sym!(
                    lib,
                    SUMeshHelperCreateWithTextureWriter
                ),
                SUMeshHelperRelease: load_sym!(lib, SUMeshHelperRelease),
                SUMeshHelperGetNumTriangles: load_sym!(lib, SUMeshHelperGetNumTriangles),
                SUMeshHelperGetNumVertices: load_sym!(lib, SUMeshHelperGetNumVertices),
                SUMeshHelperGetVertexIndices: load_sym!(lib, SUMeshHelperGetVertexIndices),
                SUMeshHelperGetVertices: load_sym!(lib, SUMeshHelperGetVertices),
                SUMeshHelperGetFrontSTQCoords: load_sym!(lib, SUMeshHelperGetFrontSTQCoords),
                SUMeshHelperGetBackSTQCoords: load_sym!(lib, SUMeshHelperGetBackSTQCoords),
                SUMeshHelperGetNormals: load_sym!(lib, SUMeshHelperGetNormals),

                _lib: lib,
                framework_path,
                api_major: 0,
                api_minor: 0,
            };

            (api.SUInitialize)();
            let mut maj: usize = 0;
            let mut min: usize = 0;
            (api.SUGetAPIVersion)(&mut maj, &mut min);
            let mut api = api;
            api.api_major = maj;
            api.api_minor = min;
            Ok(api)
        }
    }

    pub fn global() -> Result<&'static Self, String> {
        API_INSTANCE
            .get_or_init(Self::load)
            .as_ref()
            .map_err(|e| e.clone())
    }

    pub fn invalidate_model_cache(&self) {
        if let Ok(mut guard) = MODEL_CACHE.lock() {
            if let Some(mut cached) = guard.take() {
                if cached.model.is_valid() {
                    unsafe {
                        (self.SUModelRelease)(&mut cached.model);
                    }
                }
            }
        }
    }

    pub fn invalidate_model_cache_if_loaded() {
        if let Some(Ok(api)) = API_INSTANCE.get() {
            api.invalidate_model_cache();
        }
    }

    pub fn terminate_if_loaded() {
        if let Some(Ok(api)) = API_INSTANCE.get() {
            if let Ok(mut guard) = MODEL_CACHE.lock() {
                if let Some(mut cached) = guard.take() {
                    if cached.model.is_valid() {
                        unsafe {
                            (api.SUModelRelease)(&mut cached.model);
                        }
                    }
                }
            }
            unsafe {
                (api.SUTerminate)();
            }
        }
    }

    fn evict_slot(&self, slot: &mut Option<CachedModel>) {
        if let Some(mut prev) = slot.take() {
            if prev.model.is_valid() {
                unsafe {
                    (self.SUModelRelease)(&mut prev.model);
                }
            }
        }
    }

    /// Borrow a read-only `SUModelRef` backed by a 1-slot cache keyed by full POSIX
    /// `FileIdentity` (`canonical_path`, `dev`, `ino`, `size`, `mtime_ns`, `ctime_ns`)
    /// plus optional verified `sha256`.
    ///
    /// Guarantees:
    /// - Evicts stale cache entry BEFORE opening whenever identity, `sha256`, or `force_fresh`
    ///   demands a fresh SDK load (so a failed SDK open never leaves a poisoned old model behind).
    /// - Re-stats `path` after `SUModelCreateFromFileWithStatus` and aborts without caching if
    ///   the file changed mid-open.
    pub fn with_cached_model_verified<T, F>(
        &self,
        path: &Path,
        opts: CacheLookup<'_>,
        f: F,
    ) -> Result<T, CacheLoadError>
    where
        F: FnOnce(SUModelRef, c_int, bool) -> Result<T, String>,
    {
        let mut slot = MODEL_CACHE
            .lock()
            .map_err(|_| CacheLoadError::Io("Internal model cache lock poisoned".to_string()))?;

        let cur_id = match FileIdentity::from_path(path) {
            Ok(id) => id,
            Err(e) => {
                self.evict_slot(&mut slot);
                return Err(CacheLoadError::Io(e));
            }
        };

        if let Some(exp_id) = opts.expected_identity {
            if &cur_id != exp_id {
                self.evict_slot(&mut slot);
                return Err(CacheLoadError::ChangedDuringLoad(format!(
                    "File '{}' changed between audit read and SDK open (stat identity mismatch)",
                    path.display()
                )));
            }
        }

        let hit = slot.as_ref().is_some_and(|c| {
            cache_entry_matches(
                &c.identity,
                c.sha256.as_deref(),
                &cur_id,
                opts.required_sha256,
                opts.force_fresh,
            )
        });

        if hit {
            let cached = slot.as_ref().unwrap();
            return f(cached.model, cached.load_status, true).map_err(CacheLoadError::Callback);
        }

        // Always evict any previous cached model BEFORE attempting fresh SDK open.
        self.evict_slot(&mut slot);

        let guard = self
            .open_model(&cur_id.canonical_path)
            .map_err(CacheLoadError::SdkOpenFailed)?;

        let after_id = FileIdentity::from_path(path).map_err(CacheLoadError::Io)?;
        if after_id != cur_id {
            return Err(CacheLoadError::ChangedDuringLoad(format!(
                "File '{}' changed while opening via SketchUpAPI.framework (stat identity mismatch)",
                path.display()
            )));
        }

        if opts.allow_cache_store {
            let model = guard.model;
            let load_status = guard.load_status;
            std::mem::forget(guard);
            *slot = Some(CachedModel {
                identity: cur_id,
                sha256: opts.required_sha256.map(String::from),
                model,
                load_status,
            });
            let cached = slot.as_ref().unwrap();
            f(cached.model, cached.load_status, false).map_err(CacheLoadError::Callback)
        } else {
            f(guard.model, guard.load_status, false).map_err(CacheLoadError::Callback)
        }
    }

    /// Borrow a read-only `SUModelRef` backed by the 1-slot full-POSIX-identity cache.
    /// Avoids re-deserializing multi-million-face `.skp` files across consecutive MCP queries.
    pub fn with_cached_model<T, F>(&self, path: &Path, f: F) -> Result<T, String>
    where
        F: FnOnce(SUModelRef, c_int, bool) -> Result<T, String>,
    {
        self.with_cached_model_verified(
            path,
            CacheLookup {
                expected_identity: None,
                required_sha256: None,
                force_fresh: false,
                allow_cache_store: true,
            },
            f,
        )
        .map_err(CacheLoadError::into_string)
    }

    #[cfg(test)]
    pub fn create_test_skp_file(
        &self,
        dest: &Path,
        num_edges: usize,
        version_enum: c_int,
    ) -> Result<(), String> {
        unsafe {
            let create_model: unsafe extern "C" fn(*mut SUModelRef) -> c_int = *self
                ._lib
                .get(b"SUModelCreate\0")
                .map_err(|e| format!("Missing SUModelCreate: {e}"))?;
            let create_edge: unsafe extern "C" fn(
                *mut SUEdgeRef,
                *const SUPoint3D,
                *const SUPoint3D,
            ) -> c_int = *self
                ._lib
                .get(b"SUEdgeCreate\0")
                .map_err(|e| format!("Missing SUEdgeCreate: {e}"))?;
            let add_edges: unsafe extern "C" fn(SUEntitiesRef, usize, *const SUEdgeRef) -> c_int =
                *self
                    ._lib
                    .get(b"SUEntitiesAddEdges\0")
                    .map_err(|e| format!("Missing SUEntitiesAddEdges: {e}"))?;

            let mut model = SUModelRef::null();
            let r = create_model(&mut model);
            if r != SU_ERROR_NONE || !model.is_valid() {
                return Err(format!("SUModelCreate failed ({})", su_error_name(r)));
            }
            let guard = SuModelGuard {
                api: self,
                model,
                load_status: 0,
            };

            let mut ents = SUEntitiesRef::null();
            let r = (self.SUModelGetEntities)(guard.model, &mut ents);
            if r != SU_ERROR_NONE || !ents.is_valid() {
                return Err(format!("SUModelGetEntities failed ({})", su_error_name(r)));
            }

            if num_edges > 0 {
                let mut edges = Vec::with_capacity(num_edges);
                for i in 0..num_edges {
                    let mut edge = SUEdgeRef::null();
                    let p0 = SUPoint3D {
                        x: (i as f64) * 10.0,
                        y: 0.0,
                        z: 0.0,
                    };
                    let p1 = SUPoint3D {
                        x: (i as f64) * 10.0 + 5.0,
                        y: 10.0,
                        z: 0.0,
                    };
                    let er = create_edge(&mut edge, &p0, &p1);
                    if er != SU_ERROR_NONE || !edge.is_valid() {
                        return Err(format!("SUEdgeCreate failed ({})", su_error_name(er)));
                    }
                    edges.push(edge);
                }
                let ar = add_edges(ents, edges.len(), edges.as_ptr());
                if ar != SU_ERROR_NONE {
                    return Err(format!("SUEntitiesAddEdges failed ({})", su_error_name(ar)));
                }
            }

            let dest_str = dest
                .to_str()
                .ok_or_else(|| format!("Invalid UTF-8 path: {}", dest.display()))?;
            let c_dest =
                CString::new(dest_str).map_err(|_| "Path contains NUL byte".to_string())?;
            let sr =
                (self.SUModelSaveToFileWithVersion)(guard.model, c_dest.as_ptr(), version_enum);
            if sr != SU_ERROR_NONE {
                return Err(format!(
                    "SUModelSaveToFileWithVersion failed ({})",
                    su_error_name(sr)
                ));
            }
            Ok(())
        }
    }

    // ---- Safe Ergonomic Helpers ----

    pub fn read_su_string<F>(&self, f: F) -> String
    where
        F: FnOnce(*mut SUStringRef) -> c_int,
    {
        let mut s = SUStringRef::null();
        unsafe {
            if (self.SUStringCreate)(&mut s) != SU_ERROR_NONE {
                return String::new();
            }
            let r = f(&mut s);
            let out = if r == SU_ERROR_NONE {
                self.extract_string(s)
            } else {
                String::new()
            };
            (self.SUStringRelease)(&mut s);
            out
        }
    }

    pub unsafe fn extract_string(&self, s: SUStringRef) -> String {
        let mut len: usize = 0;
        if (self.SUStringGetUTF8Length)(s, &mut len) != SU_ERROR_NONE || len == 0 {
            return String::new();
        }
        let mut buf = vec![0u8; len + 1];
        let mut copied: usize = 0;
        if (self.SUStringGetUTF8)(s, buf.len(), buf.as_mut_ptr() as *mut c_char, &mut copied)
            != SU_ERROR_NONE
        {
            return String::new();
        }
        CStr::from_ptr(buf.as_ptr() as *const c_char)
            .to_string_lossy()
            .into_owned()
    }

    pub fn open_model(&self, path: &Path) -> Result<SuModelGuard<'_>, String> {
        let path_str = path
            .to_str()
            .ok_or_else(|| format!("Invalid UTF-8 path: {}", path.display()))?;
        let c_path = CString::new(path_str).map_err(|_| "Path contains NUL byte".to_string())?;
        let mut model = SUModelRef::null();
        let mut status: c_int = 0;
        let res = unsafe {
            (self.SUModelCreateFromFileWithStatus)(&mut model, c_path.as_ptr(), &mut status)
        };
        if res != SU_ERROR_NONE || !model.is_valid() {
            return Err(format!(
                "SUModelCreateFromFileWithStatus failed for '{}' ({}: code {})",
                path.display(),
                su_error_name(res),
                res
            ));
        }
        Ok(SuModelGuard {
            api: self,
            model,
            load_status: status,
        })
    }
}

pub struct SuModelGuard<'a> {
    pub api: &'a SketchUpApi,
    pub model: SUModelRef,
    pub load_status: c_int,
}

impl Drop for SuModelGuard<'_> {
    fn drop(&mut self) {
        if self.model.is_valid() {
            unsafe {
                (self.api.SUModelRelease)(&mut self.model);
            }
        }
    }
}

pub struct SuMeshHelperGuard<'a> {
    pub api: &'a SketchUpApi,
    pub mesh: SUMeshHelperRef,
}

impl Drop for SuMeshHelperGuard<'_> {
    fn drop(&mut self) {
        if self.mesh.is_valid() {
            unsafe {
                (self.api.SUMeshHelperRelease)(&mut self.mesh);
            }
        }
    }
}

pub struct SuTextureWriterGuard<'a> {
    pub api: &'a SketchUpApi,
    pub writer: SUTextureWriterRef,
}

impl Drop for SuTextureWriterGuard<'_> {
    fn drop(&mut self) {
        if self.writer.is_valid() {
            unsafe {
                (self.api.SUTextureWriterRelease)(&mut self.writer);
            }
        }
    }
}

pub struct SuTypedValueGuard<'a> {
    pub api: &'a SketchUpApi,
    pub tv: SUTypedValueRef,
}

impl Drop for SuTypedValueGuard<'_> {
    fn drop(&mut self) {
        if self.tv.is_valid() {
            unsafe {
                (self.api.SUTypedValueRelease)(&mut self.tv);
            }
        }
    }
}
