//! Persistent configuration and model profiles. Stored as JSON in
//! `%APPDATA%\Kokon\config.json`; every field has a default so older or
//! partial files keep loading.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AppError, ErrorCode};

pub const APP_NAME: &str = "Kokon";
/// Folder names before the app was renamed Kokon (2026-10-08); moved on first start.
const LEGACY_CONFIG_DIR: &str = "Qwen Local Studio";
const LEGACY_DATA_DIR: &str = "QwenLocalStudio";
/// Distinct from the installer's program folder `%LOCALAPPDATA%\Kokon`, so uninstalling
/// never touches the gallery or the models.
pub const DATA_DIR_NAME: &str = "KokonData";
pub const DEFAULT_SERVER_PORT: u16 = 39150;
pub const DEFAULT_SERVICE_PORT: u16 = 39151;
/// Port for access from other devices (`remote_access`); the token API stays on loopback.
pub const DEFAULT_REMOTE_PORT: u16 = 39152;
/// Schema 8 (2026-10-12): the upscalers folder setting is gone (always `<sdcpp>/models/upscalers`)
/// and ESRGAN tile sizes reset to automatic.
/// Schema 9 (2026-10-16, #14): profiles record their model and source; model paths edited by
/// hand on the official profile move to a profile of the user's own files.
/// Schema 10 (2026-10-19): the 8 GB preset's VRAM reserve 1 -> 1.5 GiB (unless set by hand).
/// Schema 11: additive `externalEngine` (an externally managed inference engine); older files
/// load with the field unset.
/// Schema 13 (2026-11-06, 0.12): additive per-pipeline `vlm` sub-entry + `promptBundle` and the
/// active engine's own pair.
/// Schema 14 (2026-11-12, 0.12): additive optional `vlmVision` second VLM endpoint per
/// pipeline (and on the active engine): image-grounded PUP calls (edit, area, outpaint,
/// multi-reference, compose) go there when named, falling back to `vlm`; t2i jobs always use
/// `vlm`. A pipeline that names no second door behaves exactly as before.
/// Schema 15 (2026-11-12): additive `multiUser` (default false): named accounts with their own
/// gallery on top of the single-user service. Off, the service behaves exactly as before;
/// it is set only by the users endpoints, never by a settings save.
/// Schema 16 (2026-11-23, task-037 P3): additive optional `visionEngine` (the lab's
/// click-to-select engine as a stock GGUF door behind the box's gateway — the split-box
/// path, D-037-12/13): the serving box runs no ONNX and stores no model files when the
/// door serves the lab. Deployment-level like the VLM doors: the UI carries no such field,
/// so a settings save keeps the stored one (`absorb_secrets`).
const SCHEMA_VERSION: u32 = 20;
/// `upscaler_model` value for a plain Lanczos resize (no model).
pub const LANCZOS: &str = "lanczos";
/// Upscalers offered in Settings: (file stem, label). Superscale-SP is a setup download, MoSR is
/// bundled with the app, UltraSharp is an optional download (`catalog::UPSCALER_DOWNLOADS`).
pub const UPSCALER_CHOICES: &[(&str, &str)] = &[
    ("4x_NMKD-Superscale-SP_178000_G", "Superscale-SP"),
    (crate::catalog::UPSCALER_NAME, "MoSR (experimental)"),
    ("4x-UltraSharp", "UltraSharp"),
    (LANCZOS, "Lanczos (plain resize)"),
];
/// Default model (user choice, 2026-10-12, after MoSR drew a grid on clean renders): Superscale-SP
/// on PCs, Lanczos on Macs, where ESRGAN takes minutes (1024² to 2048² on an M2 Pro: Superscale-SP
/// 5 min 45 s, Lanczos 1 s).
pub const DEFAULT_UPSCALER: &str = if cfg!(target_os = "macos") {
    LANCZOS
} else {
    UPSCALER_CHOICES[0].0
};
/// Extensions sd-server accepts for model-backed upscalers (common.cpp, commit 3f8527a).
pub const UPSCALER_EXTENSIONS: &[&str] = &["pth", "safetensors", "gguf", "pt"];
/// Profile id of the official Qwen-Image 2.1 weights (the default since schema 5).
pub const OFFICIAL_PROFILE_ID: &str = "qwen-image-2.1";
/// Profile id of Qwen-Image 2.1 files the user already had (#14): one per model.
pub const USER_PROFILE_ID: &str = "qwen-image-2.1-user";
/// The model a profile's files are (`ModelProfile::model`). Today the only one; future model
/// definitions (strategy, presets, prompts) will be looked up by this id.
pub const QWEN_IMAGE_21: &str = "qwen-image-2.1";

/// Where the text encoder's weights live. Compute always runs on the selected GPU except
/// for `Cpu`, which also computes on the CPU (slow for image editing, measured ~35×).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TextEncoderPlacement {
    /// Weights in system RAM, compute on GPU (`--params-backend te=cpu`). Recommended.
    #[default]
    Ram,
    /// Weights and compute on GPU (fastest prompt encoding, slower sampling on 16 GB).
    Gpu,
    /// Weights and compute on CPU (`--backend te=cpu`). Lowest VRAM, slow editing.
    Cpu,
    /// Let stable-diffusion.cpp's auto-fit decide.
    Auto,
    /// Every model's weights reloaded from disk when needed (`--params-backend disk`).
    /// Least memory, slower; for Macs with 16 GB of unified memory.
    Disk,
}

/// Which stable-diffusion.cpp build runs the model. Each build lives in its own folder, so
/// Folder of Kokon's Mac engine, in the stable-diffusion.cpp folder (beside `engine-metal`), and its executable
/// (the engine's kernels and resources are the `KokonEngineMac_KokonEngine.bundle` next to it).

/// switching back and forth needs no re-download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuBackend {
    /// NVIDIA (CUDA 12 build). The verified path.
    Cuda,
    /// AMD, Intel and NVIDIA through Vulkan. Works on NVIDIA; AMD/Intel unverified.
    Vulkan,
    /// Apple Silicon (Metal build, macOS 15+). Beta.
    Metal,
}

impl Default for GpuBackend {
    /// The engine of this platform when nothing is configured.
    fn default() -> Self {
        if cfg!(target_os = "macos") {
            GpuBackend::Metal
        } else {
            GpuBackend::Cuda
        }
    }
}

impl GpuBackend {
    /// ggml device-name prefix (`cuda0`, `vulkan0`).
    pub fn device_prefix(self) -> &'static str {
        match self {
            GpuBackend::Cuda => "cuda",
            GpuBackend::Vulkan => "vulkan",
            // ggml registers the Mac GPU as "MTL0" (`--list-devices`, seen on an M2 Pro).
            GpuBackend::Metal => "mtl",
        }
    }

    /// Folder of this build, relative to the stable-diffusion.cpp folder ("" = the folder
    /// itself, where the CUDA build has always been).
    pub fn engine_subdir(self) -> &'static str {
        match self {
            GpuBackend::Cuda => "",
            GpuBackend::Vulkan => "engine-vulkan",
            GpuBackend::Metal => "engine-metal",
        }
    }

    /// Engine for a GPU vendor as reported by `diagnostics::query_gpus`.
    pub fn for_vendor(vendor: &str) -> Self {
        match vendor {
            "nvidia" => GpuBackend::Cuda,
            "apple" => GpuBackend::Metal,
            _ => GpuBackend::Vulkan,
        }
    }
}

/// Effort of the refine pass of older versions (two-pass generation, removed 2026-10-06;
/// Detailed upscale, removed 2026-10-09). Kept to read their gallery records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RefineMode {
    /// Kept for old configs; behaves like Fast.
    Off,
    /// Fewer refine steps + EasyCache.
    #[default]
    Fast,
    /// More refine steps, no cache.
    Best,
}

/// Per-model planning settings. Sampling itself is fixed by the Turbo model: its 8-step
/// schedule (`planner::TURBO_SIGMAS`) at CFG 1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecommendedSettings {
    pub sampler: String,
    /// Pixel area used by Auto resolution at each quality level.
    pub area_fast: u64,
    pub area_balanced: u64,
    pub area_quality: u64,
    pub align: u32,
    pub max_side: u32,
    /// The most reference images a job for this profile may carry: the model's card
    /// (the makers' max — 10 for the current models). Enforced at job submit and in the
    /// planner; the UI reads the same number, so the composer stops at it.
    pub max_references: u32,
    /// The model's native size buckets (the official 2K table), when it has them:
    /// Auto sizes snap to the nearest bucket at or under the tier area. Models without
    /// a bucket table (H3 — continuous 4–20 MP) size by area and alignment alone.
    #[serde(default = "default_true")]
    pub buckets: bool,
    /// Measured full-run VRAM peak of the model's largest tier, plus headroom. When a
    /// card holds it, the tiers stand on their own and the Qwen-calibrated token budget
    /// (which would clamp them) is waived for every job shape, references included
    /// (D-045-1: the box's own measurement outranks the 16 GB-era calibration). `None`
    /// for models the budget describes well.
    #[serde(default)]
    pub measured_peak_mib: Option<u64>,
}

fn default_true() -> bool {
    true
}

impl Default for RecommendedSettings {
    fn default() -> Self {
        // Official Qwen-Image 2.1 Turbo settings (Qwen/Qwen-Image-2.1-Turbo model card): its
        // saved 8-step schedule with flow-matching Euler, no CFG, native 2K buckets. The
        // presets differ only in size: ~1 MP, 1.5K and native 2K.
        Self {
            sampler: "euler".into(),
            area_fast: 1024 * 1024,
            area_balanced: 1536 * 1536,
            area_quality: 2048 * 2048,
            align: 32,
            max_side: 4096,
            max_references: 10,
            buckets: true,
            measured_peak_mib: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileCapabilities {
    pub text_to_image: bool,
    pub edit: bool,
    pub multi_reference: bool,
    pub inpaint: bool,
    pub outpaint: bool,
    pub alpha: bool,
}

impl Default for ProfileCapabilities {
    fn default() -> Self {
        Self {
            text_to_image: true,
            edit: true,
            multi_reference: true,
            inpaint: true,
            outpaint: true,
            alpha: true,
        }
    }
}

/// Where a profile's files come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileSource {
    /// Downloaded by Setup from the catalog, tested with Kokon. Paths follow the folder and preset.
    Official,
    /// Files the user already had (any folder, any quantization), not tested by Kokon.
    User,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelProfile {
    pub id: String,
    pub display_name: String,
    /// The model these files are ([`QWEN_IMAGE_21`]).
    pub model: String,
    pub source: ProfileSource,
    /// Folder the user's files were found in (Setup searches it again when one has moved).
    pub scan_dir: Option<PathBuf>,
    pub diffusion_model: PathBuf,
    pub vae: PathBuf,
    pub text_encoder: PathBuf,
    pub vision_projector: Option<PathBuf>,
    /// Extra sd-server arguments specific to this model.
    pub backend_args: Vec<String>,
    pub recommended_settings: RecommendedSettings,
    pub capabilities: ProfileCapabilities,
}

impl Default for ModelProfile {
    fn default() -> Self {
        Self::official(&default_sdcpp_dir())
    }
}

impl ModelProfile {
    /// The official Qwen-Image 2.1 Turbo weights (the layout a pinned engine box uses):
    /// unsloth's Q4_K_M GGUF, Qwen's own Qwen3-VL GGUF, the texture-fix 2.1 VAE.
    /// Dormant on a split box (the engine box's own files decide); it feeds the local
    /// server's arguments when the service runs one itself.
    pub fn official(sdcpp_dir: &Path) -> Self {
        let join = |f: &str| crate::catalog::join_rel(sdcpp_dir, f);
        Self {
            id: OFFICIAL_PROFILE_ID.into(),
            display_name: "Qwen-Image 2.1 Turbo Q4_K_M (official)".into(),
            model: QWEN_IMAGE_21.into(),
            source: ProfileSource::Official,
            scan_dir: None,
            diffusion_model: join("models/qwen21/qwen-image-2.1-turbo-Q4_K_M.gguf"),
            vae: join("models/qwen21/texture_fix_vae_for_qwen_image_2.1_bf16.safetensors"),
            text_encoder: join("models/qwen21/Qwen3VL-8B-Instruct-Q4_K_M.gguf"),
            vision_projector: Some(join("models/qwen21/mmproj-Qwen3VL-8B-Instruct-F16.gguf")),
            backend_args: vec![],
            recommended_settings: RecommendedSettings::default(),
            capabilities: ProfileCapabilities::default(),
        }
    }

    /// (label, path, required) for every model file.
    pub fn files(&self) -> Vec<(&'static str, &Path, bool)> {
        let mut v = vec![
            ("Diffusion model", self.diffusion_model.as_path(), true),
            ("VAE", self.vae.as_path(), true),
            ("Text encoder (Qwen3-VL)", self.text_encoder.as_path(), true),
        ];
        if let Some(p) = &self.vision_projector {
            v.push(("Vision projector (mmproj)", p.as_path(), true));
        }
        v
    }

    /// Files the user already had.
    pub fn user(
        diffusion_model: PathBuf,
        vae: PathBuf,
        text_encoder: PathBuf,
        vision_projector: Option<PathBuf>,
    ) -> Self {
        Self {
            id: USER_PROFILE_ID.into(),
            display_name: "Qwen-Image 2.1 (your files)".into(),
            source: ProfileSource::User,
            scan_dir: None,
            diffusion_model,
            vae,
            text_encoder,
            vision_projector,
            ..Self::default()
        }
    }

    pub fn is_official(&self) -> bool {
        self.source == ProfileSource::Official
    }

    fn same_files(&self, o: &ModelProfile) -> bool {
        (
            &self.diffusion_model,
            &self.vae,
            &self.text_encoder,
            &self.vision_projector,
        ) == (
            &o.diffusion_model,
            &o.vae,
            &o.text_encoder,
            &o.vision_projector,
        )
    }

    pub fn model_name(&self) -> String {
        self.diffusion_model
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.display_name.clone())
    }
}

/// The VLM (prompt upsampler) a pipeline asks the service to call: an
/// OpenAI-compatible chat endpoint. Where it lives and which model id it
/// wants are deployment facts, so they are config (`vlm` sub-entry of a
/// model), never constants in the service — the sidecar is loaded on
/// demand through the gateway like the engine, and the service only ever
/// talks to whatever endpoint the pipeline points at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VlmEndpoint {
    /// Base URL of the OpenAI-compatible chat API, e.g.
    /// `http://127.0.0.1:8081/upstream/kokon-pup-flux-image-3-klein`.
    pub entrypoint: String,
    /// The model id sent in each request body.
    pub model: String,
    /// Bearer token for a keyed server; empty for a keyless sidecar (the
    /// header is sent only when non-empty).
    #[serde(default)]
    pub api_key: String,
}

/// An externally managed inference engine: Kokon never spawns, restarts, idle-unloads or kills
/// it. Every engine HTTP call goes to `{gateway}/{model}/...` of a load-on-demand gateway (a
/// model router that starts the engine when requested), and a running engine is accepted only
/// when it reports `model_name`. The UI treats "no engine loaded" as a normal resting state
/// (zero VRAM) and requests one explicitly.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalEngine {
    /// Base URL of the load-on-demand gateway, e.g. `http://127.0.0.1:8080/engine`.
    pub gateway: String,
    /// Bearer token for a keyed gateway; empty for a keyless gateway (the
    /// header is sent only when non-empty).
    #[serde(default)]
    pub api_key: String,
    /// The model the gateway loads on demand for this UI (its id in the gateway's vocabulary).
    pub model: String,
    /// File name of the diffusion model the running engine must report (`/capabilities`).
    pub model_name: String,
    /// Per-request overrides merged into every job's sample params (e.g. `steps`, `cfg`);
    /// `{}` = the engine's defaults for the loaded model.
    #[serde(default)]
    pub sample: serde_json::Value,
    /// The VAE tile (px) the gateway's door boots with. When set, the planner trusts
    /// that value and sends no per-job tile for this engine — the door's own tiling
    /// applies. Measured on this box's 24 GB card (task-044, 2026-11-27): the H3 VAE
    /// decodes clean in 256 px chunks but meshes a fine pixel grid on high-frequency
    /// detail in anything larger, including the full-image decode, so its entry pins
    /// 256 and the planner's large-GPU shaped tiles stay off for it.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub vae_tile_size: Option<u32>,
    /// The folder on the engine box where the upscaler models live — the door's own
    /// `--hires-upscalers-dir` (schema 20, task-047). Current builds run the upscaler as
    /// a DGL job, and the door's DGL file policy only reaches its model directories, so
    /// this is the door's own folder, never a service-side copy. The file is the entry's
    /// name + `.pth`. Unnamed: the upscaler runs on the build's one-shot endpoint when
    /// it has one (older builds), or the enlargement is a plain resize.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub upscalers_dir: Option<String>,
    /// The VLM (prompt upsampler) of the active pipeline; None = no upsampler.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub vlm: Option<VlmEndpoint>,
    /// Second VLM endpoint of the active pipeline: image-grounded jobs (edit, area,
    /// outpaint, multi-reference, compose) call it instead of `vlm` when named; None =
    /// every job mode uses `vlm` (the stock and klein pipelines name one door only).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub vlm_vision: Option<VlmEndpoint>,
    /// Prompt bundle of the active pipeline: a bundled id (a repo asset
    /// directory, [`resolve_prompt_bundle`]) or a path to a folder of prompt
    /// assets. "" = none.
    #[serde(default)]
    pub prompt_bundle: String,
}

/// The pixel area of one quality preset tier (`RecommendedSettings::area_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetAreas {
    pub fast: u64,
    pub balanced: u64,
    pub quality: u64,
}

/// The active diffusion model's data, derived by the service from the row it plans
/// with (task-043): the UI reads its refs cap and the quality-preset labels from
/// here, never from a stale profile left in the config file. External engines plan
/// with Rust-code rows (the H3 card), local engines with the profile block — either
/// way the UI shows the row the service will run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveModel {
    /// The model id in the engine's vocabulary (the external gateway's id, or the
    /// bundled engine's file name).
    pub model: String,
    pub max_references: u32,
    pub preset_areas: PresetAreas,
}

/// One selectable model behind an externally managed engine (config `models`): what the UI
/// lists in its model picker. Switching to a model sets it as the active `externalEngine`
/// (the gateway loads it on demand). Empty = no picker.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalModel {
    /// Label in the UI, e.g. "Turbo".
    pub label: String,
    /// Short description of what this model trades off (UI sub-line).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sub: Option<String>,
    /// The model the gateway loads on demand (its id in the gateway's vocabulary).
    pub model: String,
    /// File name of the diffusion model the running engine must report (`/capabilities`).
    pub model_name: String,
    /// Per-request overrides merged into every job's sample params (e.g. `steps`, `cfg`);
    /// `{}` = the engine's defaults for the loaded model.
    #[serde(default)]
    pub sample: serde_json::Value,
    /// The VAE tile (px) this pipeline's door boots with; when set the planner sends no
    /// per-job tile for this model — the door's own tiling applies (see
    /// [`ExternalEngine::vae_tile_size`]).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub vae_tile_size: Option<u32>,
    /// This model's own size row (the makers' card data — the three preset tier
    /// areas, alignment, max side, reference cap, measured peak) when it differs
    /// from the active profile's; `None` = the profile's row. Data, not code:
    /// a new model takes a row in the config file, the code keeps only the
    /// generic small / medium / maker's-native ladder (D-044-12).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub recommended_settings: Option<RecommendedSettings>,
    /// This pipeline's engine gateway override; None = the service-wide one
    /// (the active `externalEngine.gateway`). Per-pipeline pointability: a
    /// fresh deployment may run its pipelines on different gateways.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub gateway: Option<String>,
    /// The VLM (prompt upsampler) of this pipeline; None = no upsampler.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub vlm: Option<VlmEndpoint>,
    /// Second VLM endpoint of this pipeline: image-grounded jobs (edit, area, outpaint,
    /// multi-reference, compose) call it instead of `vlm` when named; None = every job
    /// mode uses `vlm`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub vlm_vision: Option<VlmEndpoint>,
    /// Prompt bundle of this pipeline: a bundled id (a repo asset directory,
    /// [`resolve_prompt_bundle`]) or a path to a folder of prompt assets.
    /// "" = none.
    #[serde(default)]
    pub prompt_bundle: String,
    /// The resolution options this model offers in the input box (schema 19):
    /// deployment data, because the native size is per-model (the Qwen 2.1
    /// doors are native at 2K, the H3 door at the measured 4096² / 16 MP)
    /// while the doors' raw limits can be higher than their native. `None` =
    /// the standard list (auto, 1k, 1.5k, 2k, source, exact size).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub resolutions: Option<Vec<crate::planner::ResolutionMode>>,
    /// Whether this model accepts a painted mask (the inpaint pass), schema
    /// 19. `None` = the model class's rule (everything does, except the box
    /// model, which has no inpaint path). `false` on the H3 entry: its
    /// editing is the card's text + reference images, no mask input — so the
    /// brush is hidden for it and a mask sent to it directly is dropped with
    /// a note (the job runs as an edit on image 1).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub supports_inpaint: Option<bool>,
}

/// The lab's click-to-select engine run **outside this box** as a stock GGUF door
/// (task-037 P3, D-037-12/13): a `vision-server` (vision.cpp — the author of the lab's
/// own ONNX exports) scheduled by the box's load-on-demand gateway. The split-box shape:
/// the serving box stores no model files and runs no ONNX; the accelerator box loads the
/// pinned GGUFs and answers the same 4-mask contract the in-process path produces, so the
/// browser stays a thin client either way and the model never lands twice.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VisionEngine {
    /// Base URL of the gateway, e.g. `http://127.0.0.1:8081/upstream` — the same root and
    /// `/upstream/<model>/<path>` route shape as `externalEngine.gateway` on a v269 matrix.
    pub gateway: String,
    /// Bearer key for a keyed gateway; empty for a keyless one (no header sent).
    #[serde(default)]
    pub api_key: String,
    /// The door's id in the gateway's vocabulary (the matrix's `kokon-vision` entry).
    pub door: String,
}

impl ExternalEngine {
    /// The folder this pipeline's prompt-bundle reference points at, resolved
    /// against the deployment's data directory.
    pub fn prompt_bundle_path(&self) -> Option<PathBuf> {
        resolve_prompt_bundle(&self.prompt_bundle, &data_dir())
    }
}

impl ExternalModel {
    /// The engine gateway this pipeline talks to: its own override, else the
    /// service-wide one.
    pub fn engine_gateway(&self, service_gateway: &str) -> String {
        self
            .gateway
            .clone()
            .unwrap_or_else(|| service_gateway.to_string())
    }

    /// The folder this pipeline's prompt-bundle reference points at, resolved
    /// against the deployment's data directory.
    pub fn prompt_bundle_path(&self) -> Option<PathBuf> {
        resolve_prompt_bundle(&self.prompt_bundle, &data_dir())
    }
}

/// The folder a prompt-bundle reference points at, resolved against a base
/// directory (the deployment's data dir in production). "" = no bundle;
/// an absolute path is used as is; a relative path with separators is joined
/// onto the base; a plain id names a repo asset directory under the base's
/// `assets` folder (the bundled sets commit there; deployments may point at
/// any other folder by path instead).
pub fn resolve_prompt_bundle(bundle: &str, base: &Path) -> Option<PathBuf> {
    let b = bundle.trim();
    if b.is_empty() {
        return None;
    }
    let p = Path::new(b);
    if p.is_absolute() {
        return Some(p.to_path_buf());
    }
    if p.components().count() > 1 {
        return Some(base.join(p));
    }
    Some(base.join("assets").join(p))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppConfig {
    pub schema_version: u32,
    pub sdcpp_dir: PathBuf,
    /// stable-diffusion.cpp build that runs the model.
    pub gpu_backend: GpuBackend,
    pub server_port: u16,
    pub service_port: u16,
    /// Open the browser UI to other devices on the network (`remote_port`, all interfaces).
    /// Needs a password first (`remote::PasswordFile`). Changed only through `/remote`: a
    /// whole-config save keeps the current values (`Engine::set_config`).
    pub remote_access: bool,
    pub remote_port: u16,
    /// Named accounts (multi-user): browsers sign in with a name and a password of their own
    /// and see and save only their own gallery; the shared password stays the operator. Set
    /// only by the users endpoints (the service keeps the stored value through every settings
    /// save), off by default: with it off the service behaves exactly as before.
    pub multi_user: bool,
    pub active_profile: String,
    pub profiles: Vec<ModelProfile>,
    /// ggml device name for diffusion + VAE, e.g. "cuda0" (see `sd-server --list-devices`).
    /// A name of another engine (e.g. "cuda0" with Vulkan) means device 0 of the active one.
    pub device: String,
    pub text_encoder_placement: TextEncoderPlacement,
    /// VRAM kept free, in GiB (passed as a negative `--max-vram`).
    pub vram_reserve_gib: f32,
    pub flash_attention: bool,
    /// Native CUDA SageAttention in the diffusion model (`--sage-attn`); ~1.5x faster
    /// steps at 2K on an RTX 5070 Ti with near-identical output. CUDA only (SM80+);
    /// ignored by other engines.
    pub sage_attention: bool,
    /// The card the engine runs on is too old for SageAttention (`GpuInfo::lacks_sage_attention`).
    /// Set by `Engine::config` from the detected GPU and shown in Settings; never read from
    /// the settings file.
    #[serde(skip_deserializing)]
    pub sage_unsupported: bool,
    /// VAE tile size in pixels (`--vae-tiling --vae-tile-size N`); 0 disables tiling.
    /// Untiled 2K decodes need ~18 GB, OOM and retry with 256px tiles (~22 s); 768px
    /// tiles decode 2K in ~4 s on a 16 GB card.
    pub vae_tile_size: u32,
    /// Storage type of the Qwen 2.1 prefix cache (text + reference K/V reused across steps,
    /// `--model-args qwen_image_2_1_prefix_cache_type=...`). "auto" picks FP32 whenever
    /// SageAttention is on: ~8 GiB for a 2 MP reference, which never fits on 16 GB, so every
    /// edit fell back to the full sequence. "q8_0" (~2.2 GiB at 2 MP) fits; "f16" halves FP32;
    /// "off" disables the cache.
    pub prefix_cache_type: String,
    /// Load all weights when the server starts (`--eager-load`) instead of on the first
    /// step of the first job (~7 s of per-segment loading).
    pub eager_load: bool,
    /// Upscaler model (file stem in the upscalers folder); the bundled MoSR runs when its file
    /// is missing.
    pub upscaler_model: String,
    /// Upscaler tile size in pixels; 0 = automatic (`planner::upscale_tile`).
    pub upscale_tile_size: u32,
    /// Share of the upscaler's result kept over a plain Lanczos enlargement (0..1; 1 = only
    /// the upscaler). Lower values tone down texture the model invents.
    pub upscale_blend: f32,
    /// Shrink the input before the upscaler so its x4 output is ~1.41x the target
    /// (`pipeline::prescale_size`): the model then sees the kind of image it was trained on,
    /// which avoided grid patterns on clean renders in an A/B on 8 images (2026-10-12).
    pub upscale_prescale: bool,
    pub extra_server_args: Vec<String>,
    /// Kept in the schema (migration log notes its removal) after Kokon's Mac engine left the
    /// product (task-031): the box runs stock engines on the gateway; the engine's choice of
    /// hardware is the gateway's, not the service's.
    #[allow(dead_code)]
    pub mac_engine: bool,
    pub output_dir: PathBuf,
    /// Results of a project the app sends go to `<output_dir>/<project title>/`, named with the
    /// date and time, instead of one folder per day. Off by default (Settings → General).
    pub project_folders: bool,
    pub keep_server_running: bool,
    /// Unload the model after this many minutes without work, also while a window or browser tab is
    /// open, so the GPU is free for other programs; the next job loads it again. 0 disables.
    pub idle_unload_minutes: u32,
    pub setup_complete: bool,
    /// Hardware preset chosen in the setup wizard (`catalog::PRESETS`).
    pub hardware_preset: String,
    /// Plan as if the GPU had this much VRAM (MiB); 0 = use the detected size. For testing
    /// smaller cards on a larger one, together with a VRAM ballast (scripts/dev).
    pub vram_override_mib: u64,
    /// System prompts of the prompt enhancer for text-to-image, edits and new images from
    /// references; "" = the built-in ones (`enhancer::T2I_SYSTEM_PROMPT`, `EDIT_SYSTEM_PROMPT`,
    /// `COMPOSE_SYSTEM_PROMPT`).
    pub enhancer_t2i_prompt: String,
    pub enhancer_edit_prompt: String,
    pub enhancer_compose_prompt: String,
    /// The user's LoRAs (Settings → LoRA), each a copy in `lora_dir`. Changed only through the
    /// LoRA endpoints: a whole-config save keeps the current list (`Engine::set_config`).
    pub loras: Vec<LoraEntry>,
    /// Opaque UI preferences (last quality, resolution mode, aspect...).
    pub ui: serde_json::Value,
    /// Externally managed inference engine (see [`ExternalEngine`]); unset = Kokon runs its own.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub external_engine: Option<ExternalEngine>,
    /// The lab's click-to-select engine as a stock GGUF door behind the gateway (see
    /// [`VisionEngine`]); unset = the service runs MobileSAM in-process (the single-box
    /// path, the stock default).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub vision_engine: Option<VisionEngine>,
    /// Selectable models of the external engine (see [`ExternalModel`]); empty = no picker.
    /// Key renamed from `flavors` in schema 12; the old key is still read.
    #[serde(alias = "flavors", skip_serializing_if = "Vec::is_empty", default)]
    pub models: Vec<ExternalModel>,
}

impl Default for AppConfig {
    fn default() -> Self {
        let sdcpp = default_sdcpp_dir();
        Self {
            schema_version: SCHEMA_VERSION,
            profiles: vec![ModelProfile::official(&sdcpp)],
            active_profile: OFFICIAL_PROFILE_ID.into(),
            sdcpp_dir: sdcpp,
            gpu_backend: GpuBackend::default(),
            server_port: DEFAULT_SERVER_PORT,
            service_port: DEFAULT_SERVICE_PORT,
            remote_access: false,
            remote_port: DEFAULT_REMOTE_PORT,
            multi_user: false,
            device: "cuda0".into(),
            text_encoder_placement: TextEncoderPlacement::Ram,
            vram_reserve_gib: 1.0,
            flash_attention: true,
            sage_attention: true,
            sage_unsupported: false,
            vae_tile_size: 768,
            prefix_cache_type: "q8_0".into(),
            eager_load: true,
            upscaler_model: DEFAULT_UPSCALER.into(),
            upscale_tile_size: 0,
            upscale_blend: 1.0,
            upscale_prescale: false,
            extra_server_args: vec![],
            mac_engine: false,
            output_dir: default_output_dir(),
            project_folders: false,
            keep_server_running: false,
            idle_unload_minutes: 10,
            setup_complete: false,
            hardware_preset: "16gb".into(),
            vram_override_mib: 0,
            enhancer_t2i_prompt: String::new(),
            enhancer_edit_prompt: String::new(),
            enhancer_compose_prompt: String::new(),
            loras: vec![],
            ui: serde_json::json!({}),
            external_engine: None,
            vision_engine: None,
            models: vec![],
        }
    }
}

/// A LoRA the user loaded. Kokon's copy is `<lora_dir>/<id>.safetensors` (see `lora.rs`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LoraEntry {
    /// File stem of the copy; also how requests name it.
    pub id: String,
    /// Shown in the app (the original file's name until the user renames it).
    pub name: String,
    /// The file the user picked (never changed by Kokon).
    pub source: PathBuf,
    pub weight: f32,
    /// Added in front of the prompt when the LoRA is used.
    pub trigger_words: String,
    /// On in every new project of the app (MCP never uses LoRAs).
    pub on_by_default: bool,
    /// Size of the copy in bytes.
    pub size: u64,
    /// From the check: the LoRA works only in part.
    pub warning: Option<String>,
    /// What the copy changed (split layers, alpha).
    pub notes: Vec<String>,
    pub added_at: String,
}

impl Default for LoraEntry {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            source: PathBuf::new(),
            weight: 1.0,
            trigger_words: String::new(),
            on_by_default: false,
            size: 0,
            warning: None,
            notes: vec![],
            added_at: String::new(),
        }
    }
}

impl LoraEntry {
    pub fn file_name(&self) -> String {
        format!("{}.safetensors", self.id)
    }
}

/// `QLS_OUTPUT_DIR` sets it for a new install (the Docker image's `/gallery` volume).
pub fn default_output_dir() -> PathBuf {
    if let Ok(p) = std::env::var("QLS_OUTPUT_DIR") {
        return PathBuf::from(p);
    }
    dirs::picture_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Pictures")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join(APP_NAME)
}

/// Where the setup wizard installs stable-diffusion.cpp and the models on a new install:
/// `%LOCALAPPDATA%\KokonData\sdcpp`.
pub fn default_sdcpp_dir() -> PathBuf {
    data_dir().join("sdcpp")
}

/// `%APPDATA%\Kokon` (roaming) — configuration.
pub fn config_dir() -> PathBuf {
    if let Ok(p) = std::env::var("QLS_CONFIG_DIR") {
        return PathBuf::from(p);
    }
    migrate_dir(
        &dirs::config_dir().unwrap_or_else(std::env::temp_dir),
        LEGACY_CONFIG_DIR,
        APP_NAME,
    )
}

/// `%LOCALAPPDATA%\KokonData` — gallery database, inputs, thumbnails, logs, models
/// installed by the setup screen.
pub fn data_dir() -> PathBuf {
    if let Ok(p) = std::env::var("QLS_DATA_DIR") {
        return PathBuf::from(p);
    }
    migrate_dir(
        &dirs::data_local_dir().unwrap_or_else(std::env::temp_dir),
        LEGACY_DATA_DIR,
        DATA_DIR_NAME,
    )
}

/// The data folder of the app's previous name (for relocating stored paths).
fn legacy_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(LEGACY_DATA_DIR)
}

/// `base\new`, moving `base\old` there first if only the old folder exists (a rename on the
/// same drive). If the move fails, e.g. while a service of the old version still holds its
/// files, the old folder stays in use and the move is retried on the next start.
pub fn migrate_dir(base: &Path, old: &str, new: &str) -> PathBuf {
    let new_path = base.join(new);
    let old_path = base.join(old);
    // Unit tests must never move the real folders of this PC (tests call it with temp dirs).
    if cfg!(test) && !base.starts_with(std::env::temp_dir()) {
        return new_path;
    }
    if new_path.exists() || !old_path.is_dir() {
        return new_path;
    }
    match std::fs::rename(&old_path, &new_path) {
        Ok(()) => {
            tracing::info!("moved {} to {}", old_path.display(), new_path.display());
            new_path
        }
        Err(e) => {
            tracing::warn!(
                "could not move {} to {} ({e}); using the old folder",
                old_path.display(),
                new_path.display()
            );
            old_path
        }
    }
}

/// `p` inside the old data folder after that folder was moved: the same path in the new one.
fn relocate(p: &mut PathBuf, old: &Path, new: &Path) {
    if old.exists() || old == new {
        return;
    }
    if let Ok(rest) = p.strip_prefix(old) {
        *p = new.join(rest);
    }
}

impl AppConfig {
    pub fn path() -> PathBuf {
        config_dir().join("config.json")
    }

    pub fn load() -> Self {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            // Windows PowerShell 5.1 writes UTF-8 with a BOM; accept it.
            Ok(s) => match serde_json::from_str::<AppConfig>(s.trim_start_matches('\u{feff}')) {
                Ok(mut c) => {
                    if c.profiles.is_empty() {
                        c.profiles
                            .push(ModelProfile::official(&c.sdcpp_dir));
                        c.active_profile = OFFICIAL_PROFILE_ID.into();
                    }
                    if c.schema_version < 8 {
                        // ESRGAN tile sizes don't carry over to MoSR, which picks its own by
                        // GPU memory. The custom upscalers folder key is ignored.
                        c.upscale_tile_size = 0;
                        // 0.9.0's default moves to the new one; a model picked by hand stays.
                        if c.upscaler_model.trim() == "4x-UltraSharp" {
                            c.upscaler_model = DEFAULT_UPSCALER.into();
                        }
                    }
                    if c.schema_version < 7 {
                        // Turbo only (2026-10-09): the official profile moves from the base
                        // Qwen-Image 2.1 weights to the Turbo model.
                        for p in &mut c.profiles {
                            if p.id == OFFICIAL_PROFILE_ID {
                                let official = ModelProfile::official(&c.sdcpp_dir);
                                p.display_name = official.display_name;
                                p.diffusion_model = official.diffusion_model;
                            }
                            p.recommended_settings = RecommendedSettings::default();
                        }
                    }
                    // Paths into the data folder of the app's old name (models installed by the
                    // setup screen) follow the folder to its new name.
                    if std::env::var("QLS_DATA_DIR").is_err() {
                        c.relocate_paths(&legacy_data_dir(), &data_dir());
                    }
                    if c.schema_version < 9 {
                        // Older files have no source: every profile but the official one is
                        // the user's.
                        for p in &mut c.profiles {
                            if p.id != OFFICIAL_PROFILE_ID {
                                p.source = ProfileSource::User;
                            }
                        }
                        c.keep_hand_edited_paths();
                    }
                    if c.schema_version < 10
                        && c.hardware_preset == "8gb"
                        && c.vram_reserve_gib == 1.0
                    {
                        c.vram_reserve_gib = 1.5;
                    }
                    // Idle unload now also applies with a window open: the old default (15) moves
                    // to the new one; a value set by hand stays.
                    if c.schema_version < 11 && c.idle_unload_minutes == 15 {
                        c.idle_unload_minutes = 10;
                    }
                    if c.schema_version < 12 {
                        // The picker's key was renamed `flavors` to `models`: it lists whole
                        // models, not just variants of one. Old files still read through the
                        // serde alias; the first save writes the new key.
                        tracing::debug!("config migrated to schema 12 (`flavors` -> `models`)");
                    }
                    if c.schema_version < 13 {
                        // Additive: the per-model entries gained a gateway override, a `vlm`
                        // sub-entry and a prompt-bundle reference; the active engine gained
                        // `vlm`/`promptBundle`. Old files read with empty defaults; the
                        // first save writes the new schema.
                        tracing::debug!("config migrated to schema 13 (per-pipeline vlm + prompt bundle)");
                    }
                    if c.schema_version < 14 {
                        // Additive: the per-model entries (and the active engine) may name a
                        // second VLM endpoint, `vlmVision`, for image-grounded jobs; old
                        // files read with it unset and behave exactly as before.
                        tracing::debug!("config migrated to schema 14 (vlmVision for image-grounded PUP calls)");
                    }
                    if c.schema_version < 15 {
                        // Additive: the multi-user gate (named accounts with their own
                        // gallery). Old files read it as off, which is the stock behaviour.
                        tracing::debug!("config migrated to schema 15 (multi-user gate)");
                    }
                    if c.schema_version < 16 {
                        // Additive: the lab's segment engine as a stock GGUF door behind the
                        // box's gateway (task-037 P3). Old files read it as unset, which is
                        // exactly the single-box behaviour: the service runs the model in-process.
                        tracing::debug!("config migrated to schema 16 (visionEngine door for the lab)");
                    }
                    if c.schema_version < 17 {
                        // The product is the box (task-031): the desktop-app fields of schema
                        // 16 files (hardware preset, bundled-server tuning) keep their values
                        // but no longer act; the service box's config is read as-is.
                        tracing::debug!("config migrated to schema 17 (the service box keeps a stock config)");
                    }
                    if c.schema_version < 18 {
                        // The project list moves from its own file to the box's database
                        // (task-032): the file stays a read-only export for this one version
                        // so a rollback reads it, and the next bump retires it (D-032-1).
                        tracing::debug!("config migrated to schema 18 (projects live in the database; the file stays a read-only export for this version)");
                    }
                    if c.schema_version < 20 {
                        // Additive: the upscaler folder on the engine box (task-047). Old
                        // files read it as unset, which runs the upscaler on the build's
                        // one-shot endpoint (or falls back to a plain resize).
                        tracing::debug!("config migrated to schema 20 (the upscaler folder on the engine box)");
                    }
                    // The official weights are always available as a profile, built for the
                    // configured folder and preset; the active one stays as it is.
                    c.normalize();
                    c.schema_version = c.schema_version.max(SCHEMA_VERSION);
                    c
                }
                Err(e) => {
                    tracing::warn!(
                        "config at {} is invalid ({e}); using defaults",
                        path.display()
                    );
                    let _ = std::fs::copy(path, path.with_extension("json.invalid"));
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> Result<(), AppError> {
        self.save_to(&Self::path())
    }

    /// Atomic write: temp file + rename.
    pub fn save_to(&self, path: &Path) -> Result<(), AppError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| AppError::io("create the settings folder", dir, e))?;
        }
        // Unique per writer: concurrent saves of the same file (tests share one config dir)
        // must not race on one temp name — a rename taking another writer's file is an
        // ENOENT, not an overwrite.
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = path.with_file_name(format!(
            "{}.{}.{}.tmp",
            path.file_name().and_then(|f| f.to_str()).unwrap_or("config.json"),
            std::process::id(),
            n
        ));
        let json = serde_json::to_string_pretty(self).map_err(AppError::internal)?;
        std::fs::write(&tmp, json).map_err(|e| AppError::io("write settings", &tmp, e))?;
        std::fs::rename(&tmp, path).map_err(|e| AppError::io("save settings", path, e))?;
        Ok(())
    }

    pub fn profile(&self) -> &ModelProfile {
        self.profiles
            .iter()
            .find(|p| p.id == self.active_profile)
            .unwrap_or(&self.profiles[0])
    }

    pub fn external_engine(&self) -> Option<&ExternalEngine> {
        self.external_engine.as_ref()
    }

    /// The lab's segment door, if one is named and complete (an entry the UI's empty-default
    /// deserialisation can produce, `{}`, does not count: no gateway or door id, no door).
    pub fn vision_engine(&self) -> Option<&VisionEngine> {
        self.vision_engine
            .as_ref()
            .filter(|v| !v.gateway.trim().is_empty() && !v.door.trim().is_empty())
    }

    /// The product is the box (task-031): the service adopts its engine through the
    /// gateway. A config without an external engine is a stock upstream config — this
    /// build cannot drive one, and the error says so plainly.
    pub fn require_external_engine(&self) -> Result<(), AppError> {
        if self.external_engine().is_some() {
            Ok(())
        } else {
            Err(AppError::new(
                ErrorCode::InvalidConfig,
                "this version of Kokon runs against an external engine — point it at your gateway (set externalEngine in the config)",
            ))
        }
    }

    /// A settings save round-trips the config through the UI, which never shows the key
    /// fields (the UI's `ExternalEngine` type has no gateway key at all): an empty key in
    /// the incoming config therefore means "unchanged", and the stored value is kept for
    /// the gateway and for each VLM of a model the UI knows by id. Measured incident
    /// (2026-11-11 box): the first settings save after the 0.12 upgrade carried an empty
    /// key and every request to the keyed gateway answered 401 until the key was restored
    /// by hand.
    pub fn absorb_secrets(&mut self, from: &AppConfig) {
        // The lab's segment door is deployment state the UI never carries (it has no
        // `visionEngine` field at all): an incoming config without one inherits the
        // stored door, the same rule as the VLM doors — otherwise a routine settings
        // save would silently strand a split box's lab on the download path.
        if self.vision_engine.is_none() || {
            self.vision_engine
                .as_ref()
                .is_some_and(|v| v.gateway.trim().is_empty() || v.door.trim().is_empty())
        } {
            self.vision_engine = from.vision_engine.clone();
        }
        if let (Some(e), Some(f)) = (&mut self.external_engine, &from.external_engine) {
            if e.api_key.trim().is_empty() && !f.api_key.trim().is_empty() {
                e.api_key = f.api_key.clone();
            }
            // (3) A bundle the UI does not carry must not be wiped the way the keys
            // were: a save or switch that arrives with an empty promptBundle keeps
            // the stored one - but only within the same model family: a qwen-family
            // bundle on a BFL pipeline would silently write the wrong captions, so
            // across families the empty value stands (the job then fails
            // explicitly instead). An explicit non-empty bundle always wins (a
            // picker entry carries its own).
            let same_family = crate::enhancer::bfl_pup(&f.model) == crate::enhancer::bfl_pup(&e.model);
            if same_family && e.prompt_bundle.trim().is_empty() && !f.prompt_bundle.trim().is_empty() {
                e.prompt_bundle = f.prompt_bundle.clone();
            }
            // (4) The VLM is deployment-level on this topology (one PUP behind the
            // same gateway door serves every pipeline), and the 0.12 picker entries
            // carry no vlm field at all: a switch that arrives without one inherits
            // the stored endpoint instead of silently leaving the new model without
            // an enhancer (2026-11-12 box: switching to a BFL model dropped the
            // shared VLM and the Prompt+ switch disappeared with it).
            if e.vlm.is_none() {
                e.vlm = f.vlm.clone();
            }
            // A saved second door is deployment state too: an incoming config that names
            // none (the stock UI carries no such field) keeps the stored one, the same way
            // the plain door is kept.
            if e.vlm_vision.is_none() {
                e.vlm_vision = f.vlm_vision.clone();
            }
        }
        for m in &mut self.models {
            let from_m = from.models.iter().find(|f| f.model == m.model);
            if let (Some(v), Some(fv)) = (m.vlm.as_mut(), from_m.and_then(|f| f.vlm.as_ref())) {
                if v.api_key.trim().is_empty() && !fv.api_key.trim().is_empty() {
                    v.api_key = fv.api_key.clone();
                }
            }
            // The second door: an incoming name without one keeps the stored endpoint;
            // a present one inherits the stored key (same rule as the plain door).
            match (m.vlm_vision.as_mut(), from_m.and_then(|f| f.vlm_vision.as_ref())) {
                (None, Some(fv)) => m.vlm_vision = Some(fv.clone()),
                (Some(v), Some(fv)) => {
                    if v.api_key.trim().is_empty() && !fv.api_key.trim().is_empty() {
                        v.api_key = fv.api_key.clone();
                    }
                }
                _ => {}
            }
            if m.prompt_bundle.trim().is_empty() {
                if let Some(f) = from.models.iter().find(|f| f.model == m.model) {
                    if !f.prompt_bundle.trim().is_empty() {
                        m.prompt_bundle = f.prompt_bundle.clone();
                    }
                }
            }
        }
    }

    /// Whether the active pipeline has a prompt enhancer this service can use: a
    /// pipeline-specific endpoint (models[].vlm), or - for a BFL pipeline - the
    /// shared externalEngine.vlm: the same two sources the job's upsample routing
    /// picks between (engine.rs). A stock engine reports its own text endpoint via
    /// capabilities; a stock engine behind the gateway has none, so there the VLM
    /// is the enhancer, and it is what the UI's Prompt+ switch is keyed on (the
    /// `text_generation` field of /status).
    pub fn external_enhancer_configured(&self) -> bool {
        let Some(e) = self.external_engine.as_ref() else {
            return false;
        };
        self.models.iter().any(|m| m.model == e.model && m.vlm.is_some())
            || (crate::enhancer::bfl_pup(&e.model) && e.vlm.is_some())
    }

    /// Base URL of the inference engine's API: the external gateway when configured,
    /// otherwise the local server on the configured port.
    pub fn engine_base_url(&self) -> String {
        match &self.external_engine {
            Some(e) => format!("{}/{}", e.gateway.trim_end_matches('/'), e.model),
            None => format!("http://127.0.0.1:{}", self.server_port),
        }
    }

    /// Bearer key for the external gateway: `Some` only when an `externalEngine` is
    /// configured and its `apiKey` is non-blank (a keyless gateway sends no header).
    pub fn engine_api_key(&self) -> Option<String> {
        self.external_engine
            .as_ref()
            .map(|e| e.api_key.trim().to_string())
            .filter(|k| !k.is_empty())
    }

    pub fn user_profile(&self) -> Option<&ModelProfile> {
        self.profiles.iter().find(|p| p.id == USER_PROFILE_ID)
    }

    /// Keeps the invariants every saved config has: the official profile exists and points to
    /// the official files of the configured folder and preset (its tuning is kept), every
    /// other profile is the user's, and the active profile exists.
    pub fn normalize(&mut self) {
        // A prompt equal to the built-in one is saved as "" so it follows future defaults.
        for (custom, default) in [
            (
                &mut self.enhancer_t2i_prompt,
                crate::enhancer::T2I_SYSTEM_PROMPT,
            ),
            (
                &mut self.enhancer_edit_prompt,
                crate::enhancer::EDIT_SYSTEM_PROMPT,
            ),
            (
                &mut self.enhancer_compose_prompt,
                crate::enhancer::COMPOSE_SYSTEM_PROMPT,
            ),
        ] {
            if custom.trim().is_empty() || custom.trim() == default {
                custom.clear();
            }
        }
        for p in &mut self.profiles {
            p.source = if p.id == OFFICIAL_PROFILE_ID {
                ProfileSource::Official
            } else {
                ProfileSource::User
            };
            if p.model.trim().is_empty() {
                p.model = QWEN_IMAGE_21.into();
            }
        }
        let mut official = ModelProfile::official(&self.sdcpp_dir);
        match self
            .profiles
            .iter_mut()
            .find(|p| p.id == OFFICIAL_PROFILE_ID)
        {
            Some(p) => {
                official.recommended_settings = p.recommended_settings.clone();
                official.backend_args = p.backend_args.clone();
                official.capabilities = p.capabilities.clone();
                *p = official;
            }
            None => self.profiles.insert(0, official),
        }
        if !self.profiles.iter().any(|p| p.id == self.active_profile) {
            self.active_profile = OFFICIAL_PROFILE_ID.into();
        }
    }

    /// Before schema 9, own files were set by editing the official profile's paths
    /// (Settings → Models, or config.json by hand). When those files are all there, they move
    /// to the user profile (active if the official one was), so presets can't overwrite them.
    fn keep_hand_edited_paths(&mut self) {
        let canonical = ModelProfile::official(&self.sdcpp_dir);
        let Some(p) = self.profiles.iter().find(|p| p.id == OFFICIAL_PROFILE_ID) else {
            return;
        };
        if p.same_files(&canonical)
            || !p.files().iter().all(|(_, f, _)| f.is_file())
            || self.user_profile().is_some()
        {
            return;
        }
        let mut user = ModelProfile::user(
            p.diffusion_model.clone(),
            p.vae.clone(),
            p.text_encoder.clone(),
            p.vision_projector.clone(),
        );
        user.recommended_settings = p.recommended_settings.clone();
        user.backend_args = p.backend_args.clone();
        tracing::info!(
            "model paths edited on the official profile moved to the profile of your own files"
        );
        self.profiles.push(user);
        if self.active_profile == OFFICIAL_PROFILE_ID {
            self.active_profile = USER_PROFILE_ID.into();
        }
    }



    /// VRAM (MiB) the user's own files take beyond the official ones, which the planner's
    /// budgets were measured with: a larger diffusion model (and, with unified memory, a larger
    /// text encoder) leaves less room for the images. 0 for the official files.
    pub fn model_vram_extra_mib(&self, unified: bool) -> u64 {
        let p = self.profile();
        if p.is_official() {
            return 0;
        }
        let size = |f: &Path| std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
        let te = size(&p.text_encoder) + p.vision_projector.as_deref().map(size).unwrap_or(0);
        extra_weights_mib(size(&p.diffusion_model), te, unified)
    }

    pub fn relocate_paths(&mut self, old: &Path, new: &Path) {
        relocate(&mut self.sdcpp_dir, old, new);
        for p in &mut self.profiles {
            for f in [&mut p.diffusion_model, &mut p.vae, &mut p.text_encoder] {
                relocate(f, old, new);
            }
            if let Some(v) = p.vision_projector.as_mut() {
                relocate(v, old, new);
            }
        }
    }

    /// VRAM the planner should assume: the override when set, otherwise the detected size.
    pub fn planning_vram_mib(&self, detected: Option<u64>) -> Option<u64> {
        if self.vram_override_mib > 0 {
            Some(self.vram_override_mib)
        } else {
            detected
        }
    }




    /// `--vae-tile-size` the engine runs with: the setting, at most
    /// [`crate::planner::VULKAN_VAE_TILE`] on Vulkan; 0 = no server-side tiling.
    pub fn server_vae_tile_size(&self) -> u32 {
        match self.gpu_backend {
            GpuBackend::Vulkan => self.vae_tile_size.min(crate::planner::VULKAN_VAE_TILE),
            _ => self.vae_tile_size,
        }
    }

    /// The VAE tile the running server tiles with: the external engine's door value when
    /// set (the box's own measured number — its capabilities cannot report boot flags),
    /// else this box's configuration.
    pub fn effective_vae_tile_size(&self) -> u32 {
        let ee = self.external_engine.as_ref();
        // The active model's own pin, then the engine-level one, then the box's.
        let active_pin = ee
            .as_ref()
            .and_then(|e| self.models.iter().find(|m| m.model == e.model))
            .and_then(|m| m.vae_tile_size);
        active_pin.or_else(|| ee.and_then(|e| e.vae_tile_size)).unwrap_or_else(|| self.server_vae_tile_size())
    }

    /// SageAttention is requested and the engine and card support it.
    pub fn uses_sage_attention(&self) -> bool {
        self.sage_attention && !self.sage_unsupported && self.gpu_backend == GpuBackend::Cuda
    }

    /// Folder of the upscaler (`--hires-upscalers-dir`).
    /// Kokon's copies of the user's LoRAs (`--lora-model-dir`). Not `models/loras`, where users
    /// and tools keep their own files: the engine would list those too.
    pub fn lora_dir(&self) -> PathBuf {
        self.sdcpp_dir.join("models").join("kokon-loras")
    }

    pub fn upscalers_dir(&self) -> PathBuf {
        crate::catalog::join_rel(&self.sdcpp_dir, crate::catalog::UPSCALERS_SUBDIR)
    }

    /// The upscaler that runs (name, file): the chosen model when its file is in the upscalers
    /// folder (sd-server resolves `<dir>/<name>.<ext>` the same way), else the bundled MoSR.
    pub fn upscaler(&self) -> Option<(String, PathBuf)> {
        let name = self.upscaler_model.trim();
        if name == LANCZOS {
            return None;
        }
        let dir = self.upscalers_dir();
        if !name.is_empty() && name != crate::catalog::UPSCALER_NAME {
            if let Some(p) = UPSCALER_EXTENSIONS
                .iter()
                .map(|e| dir.join(format!("{name}.{e}")))
                .find(|p| p.is_file())
            {
                return Some((name.to_string(), p));
            }
        }
        let d = crate::catalog::UPSCALER;
        d.is_present(&self.sdcpp_dir).then(|| {
            (
                crate::catalog::UPSCALER_NAME.to_string(),
                d.path(&self.sdcpp_dir),
            )
        })
    }

    /// The file of [`Self::upscaler`].
    pub fn upscaler_file(&self) -> Option<PathBuf> {
        self.upscaler().map(|(_, p)| p)
    }
    /// The upscaler name planning assumes. With an external engine the engine box holds the
    /// file and reports its own list (the job's fresh capabilities fetch is the arbiter), so
    /// the configured name stands as-is; otherwise it is the name of the local file the
    /// bundled engine loads (task-038: a split box fell back to Lanczos although the engine
    /// had the model, because this box's copy was absent, 2026-11-23).
    pub fn upscaler_name(&self) -> Option<String> {
        if self.external_engine().is_some() {
            let n = self.upscaler_model.trim();
            (!n.is_empty() && n != LANCZOS).then(|| n.to_string())
        } else {
            self.upscaler().map(|u| u.0)
        }
    }

    /// A save from a browser (another device) changes the app's settings, not the computer's:
    /// folders, model files, ports, engine arguments and network access keep their values in
    /// `current`. Those take a path on the server or decide what runs there, and only the
    /// desktop app (or the config file) sets them.
    pub fn keep_computer_settings(&mut self, current: &AppConfig) {
        self.sdcpp_dir = current.sdcpp_dir.clone();
        self.output_dir = current.output_dir.clone();
        self.profiles = current.profiles.clone();
        self.active_profile = current.active_profile.clone();
        self.extra_server_args = current.extra_server_args.clone();
        self.server_port = current.server_port;
        self.service_port = current.service_port;
        self.remote_access = current.remote_access;
        self.remote_port = current.remote_port;
        self.multi_user = current.multi_user;
    }

    pub fn validate(&self) -> Result<(), AppError> {
        if self.server_port == self.service_port {
            return Err(AppError::new(
                ErrorCode::InvalidConfig,
                "The inference server and the app service cannot use the same port.",
            ));
        }
        if self.remote_port == self.server_port || self.remote_port == self.service_port {
            return Err(AppError::new(
                ErrorCode::InvalidConfig,
                "The port for other devices must differ from the app's own ports.",
            ));
        }
        if self.server_port < 1024 || self.service_port < 1024 || self.remote_port < 1024 {
            return Err(AppError::new(
                ErrorCode::InvalidConfig,
                "Ports must be 1024 or higher.",
            ));
        }
        if !(0.0..=64.0).contains(&self.vram_reserve_gib) {
            return Err(AppError::new(
                ErrorCode::InvalidConfig,
                "VRAM reserve must be between 0 and 64 GiB.",
            ));
        }
        if self.device.trim().is_empty() || !self.device.chars().all(|c| c.is_ascii_alphanumeric())
        {
            return Err(AppError::new(
                ErrorCode::InvalidConfig,
                "Device must be a backend name such as cuda0.",
            ));
        }
        if self.prefix_cache_type.is_empty()
            || !self
                .prefix_cache_type
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(AppError::new(
                ErrorCode::InvalidConfig,
                "Prefix cache type must be auto, off, or a weight type such as q8_0 or f16.",
            ));
        }
        if self.profiles.is_empty() {
            return Err(AppError::new(
                ErrorCode::InvalidConfig,
                "No model profile configured.",
            ));
        }
        if !(0.0..=1.0).contains(&self.upscale_blend) {
            return Err(AppError::new(
                ErrorCode::InvalidConfig,
                "Upscaler blend must be between 0 and 100 %.",
            ));
        }
        if self.vram_override_mib != 0 && !(4096..=196_608).contains(&self.vram_override_mib) {
            return Err(AppError::new(
                ErrorCode::InvalidConfig,
                "Simulated VRAM must be between 4096 and 196608 MiB (or 0 to detect it).",
            ));
        }
        let max = crate::enhancer::MAX_SYSTEM_PROMPT_CHARS;
        if [
            &self.enhancer_t2i_prompt,
            &self.enhancer_edit_prompt,
            &self.enhancer_compose_prompt,
        ]
        .iter()
        .any(|p| p.chars().count() > max)
        {
            return Err(AppError::new(
                ErrorCode::InvalidConfig,
                format!("Prompt enhancer instructions can be at most {max} characters."),
            ));
        }
        for p in &self.profiles {
            if p.recommended_settings.max_references < 1 {
                return Err(AppError::new(
                    ErrorCode::InvalidConfig,
                    "A profile's max references must be at least 1.",
                ));
            }
        }
        Ok(())
    }
}

/// [`AppConfig::model_vram_extra_mib`] for files of these sizes (bytes; text encoder plus
/// vision projector together). Smaller files give nothing back: the budgets stay as measured
/// (with the Q4_K; the default Q4_K_M counts its extra ~140 MiB).
fn extra_weights_mib(diffusion: u64, text_encoder: u64, unified: bool) -> u64 {
    // The reference sizes of the official files the estimate was measured against
    // (0.12 catalog): Q4_K 4_050_916_384, Q4_K_M 4_199_565_120, TE Q4_K_M 5_027_784_800,
    // vision projector 1_159_029_824.
    const Q4_K: u64 = 4_050_916_384;
    const TE: u64 = 5_027_784_800 + 1_159_029_824;
    let mut extra = diffusion.saturating_sub(Q4_K);
    if unified {
        extra += text_encoder.saturating_sub(TE);
    }
    extra >> 20
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Empty files at every path of `p`.
    fn touch_files(p: &ModelProfile) {
        for (_, f, _) in p.files() {
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b"").unwrap();
        }
    }

    fn own_files(dir: &Path) -> ModelProfile {
        let m = dir.join("ComfyUI").join("models");
        ModelProfile::user(
            m.join("diffusion_models").join("turbo_int8.safetensors"),
            m.join("vae").join("vae.safetensors"),
            m.join("text_encoders").join("qwen3vl_fused.safetensors"),
            None,
        )
    }

    #[test]
    fn enhancer_prompts_default_blank_and_are_capped() {
        let mut c = AppConfig::default();
        assert!(
            c.enhancer_t2i_prompt.is_empty() && c.enhancer_edit_prompt.is_empty(),
            "built-in by default"
        );
        // Older settings files have no such keys.
        let old: AppConfig = serde_json::from_str(r#"{"schemaVersion":9}"#).unwrap();
        assert!(old.enhancer_edit_prompt.is_empty() && old.enhancer_compose_prompt.is_empty());
        // A restored default is saved blank, so it follows future defaults; a custom one stays.
        c.enhancer_t2i_prompt = format!("{}\n", crate::enhancer::T2I_SYSTEM_PROMPT);
        c.enhancer_edit_prompt = "Retouch jewelry only.".into();
        c.normalize();
        assert_eq!(
            (
                c.enhancer_t2i_prompt.as_str(),
                c.enhancer_edit_prompt.as_str()
            ),
            ("", "Retouch jewelry only.")
        );
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["enhancerEditPrompt"], "Retouch jewelry only.");
        assert!(c.validate().is_ok());
        c.enhancer_compose_prompt = format!(" {} ", crate::enhancer::COMPOSE_SYSTEM_PROMPT);
        c.normalize();
        assert!(c.enhancer_compose_prompt.is_empty());
        c.enhancer_edit_prompt = "x".repeat(crate::enhancer::MAX_SYSTEM_PROMPT_CHARS + 1);
        assert!(c.validate().is_err());
        c.enhancer_edit_prompt.clear();
        c.enhancer_compose_prompt = "x".repeat(crate::enhancer::MAX_SYSTEM_PROMPT_CHARS + 1);
        assert!(c.validate().is_err());
    }

    #[test]
    fn hand_edited_official_paths_move_to_the_user_profile() {
        let dir = tempfile::tempdir().unwrap();
        let sd = dir.path().join("sd");
        let mine = own_files(dir.path());
        touch_files(&mine);
        // badraymen's config (#14): the official profile pointed at ComfyUI files by hand.
        let mut old = AppConfig {
            sdcpp_dir: sd.clone(),
            schema_version: 8,
            ..AppConfig::default()
        };
        old.normalize();
        let p = &mut old.profiles[0];
        (p.diffusion_model, p.vae, p.text_encoder, p.vision_projector) = (
            mine.diffusion_model.clone(),
            mine.vae.clone(),
            mine.text_encoder.clone(),
            None,
        );
        p.backend_args = vec!["--x".into()];
        let path = dir.path().join("config.json");
        old.save_to(&path).unwrap();
        let c = AppConfig::load_from(&path);
        assert_eq!(
            c.active_profile, USER_PROFILE_ID,
            "the edited files stay in use"
        );
        let user = c.profile();
        assert_eq!(
            (
                user.source,
                user.diffusion_model.clone(),
                user.vision_projector.clone()
            ),
            (ProfileSource::User, mine.diffusion_model.clone(), None)
        );
        assert_eq!(user.backend_args, vec!["--x".to_string()]);
        assert_eq!(user.model, QWEN_IMAGE_21);
        let off = c
            .profiles
            .iter()
            .find(|p| p.id == OFFICIAL_PROFILE_ID)
            .unwrap();
        assert!(
            off.same_files(&ModelProfile::official(&sd)) && off.is_official(),
            "the official profile is official again"
        );
        c.save_to(&path).unwrap();
        assert_eq!(
            AppConfig::load_from(&path),
            c,
            "nothing changes on the next load"
        );

        // Edited paths whose files are gone are not kept: back to the official files.
        std::fs::remove_file(&mine.vae).unwrap();
        old.save_to(&path).unwrap();
        let c = AppConfig::load_from(&path);
        assert_eq!(
            (c.active_profile.as_str(), c.profiles.len()),
            (OFFICIAL_PROFILE_ID, 1)
        );
        assert!(
            c.profile()
                .same_files(&ModelProfile::official(&sd))
        );
    }

    #[test]
    fn larger_own_files_take_planning_memory() {
            assert_eq!(extra_weights_mib(4_050_916_384, 0, false), 0);
        assert_eq!(
            extra_weights_mib(4_050_916_384 / 2, 0, false),
            0,
            "smaller files give nothing back"
        );
        assert_eq!(
            extra_weights_mib(4_050_916_384 + (6 << 30), 0, false),
            6 * 1024
        );
        assert_eq!(
            extra_weights_mib(0, 8_709_519_456, false),
            0,
            "the text encoder sits in system RAM"
        );
        assert!(
            extra_weights_mib(0, 8_709_519_456, true) > 2000,
            "unified memory: it shares the GPU's memory"
        );
        // The official profile is what the budgets were measured with.
        assert_eq!(AppConfig::default().model_vram_extra_mib(true), 0);
    }

    #[test]
    fn defaults_match_spec() {
        let c = AppConfig::default();
        let p = c.profile();
        assert_eq!(p.id, OFFICIAL_PROFILE_ID);
        assert!(p.diffusion_model.starts_with(default_sdcpp_dir()));
        // A new install (no earlier model file in the folder) gets the Q4_K_M.
        let dir = tempfile::tempdir().unwrap();
        let mut fresh = AppConfig {
            sdcpp_dir: dir.path().to_path_buf(),
            ..AppConfig::default()
        };
        fresh.normalize();
        assert_eq!(
            fresh.profile().display_name,
            "Qwen-Image 2.1 Turbo Q4_K_M (official)"
        );
        assert!(
            fresh
                .profile()
                .diffusion_model
                .ends_with("qwen-image-2.1-turbo-Q4_K_M.gguf")
        );
        assert_eq!(c.hardware_preset, "16gb");
        assert_eq!(c.planning_vram_mib(Some(16303)), Some(16303));
        assert_eq!(c.device, "cuda0");
        assert_eq!(c.vram_reserve_gib, 1.0);
        assert!(c.flash_attention);
        assert!(!c.keep_server_running);
        assert!(c.validate().is_ok());
        assert_eq!(p.files().len(), 4);
        assert_eq!(c.upscale_tile_size, 0, "automatic");
        let default_model = if cfg!(target_os = "macos") {
            "lanczos"
        } else {
            "4x_NMKD-Superscale-SP_178000_G"
        };
        assert_eq!(
            (
                c.upscaler_model.as_str(),
                c.upscale_blend,
                c.upscale_prescale
            ),
            (default_model, 1.0, false)
        );
        assert_eq!(
            c.upscalers_dir(),
            default_sdcpp_dir().join("models").join("upscalers")
        );
    }

    #[test]
    fn engine_choice_sets_flags() {
        let mut c = AppConfig::default();
        c.gpu_backend = GpuBackend::Cuda;
        assert!(c.uses_sage_attention());
        c.sage_unsupported = true;
        assert!(!c.uses_sage_attention(), "pre-Ampere card");
        let saved: AppConfig = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert!(!saved.sage_unsupported, "detected per run, not read back");
        c.sage_unsupported = false;
        c.gpu_backend = GpuBackend::Vulkan;
        assert!(!c.uses_sage_attention(), "SageAttention is CUDA only");
        assert_eq!(GpuBackend::for_vendor("nvidia"), GpuBackend::Cuda);
        assert_eq!(GpuBackend::for_vendor("amd"), GpuBackend::Vulkan);
        assert_eq!(GpuBackend::for_vendor("apple"), GpuBackend::Metal);
        c.gpu_backend = GpuBackend::Metal;
        assert!(!c.uses_sage_attention());
        // Configs written before the field existed keep this platform's engine.
        let old: AppConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(
            old.gpu_backend,
            if cfg!(target_os = "macos") {
                GpuBackend::Metal
            } else {
                GpuBackend::Cuda
            }
        );
        let json = serde_json::to_string(&c).unwrap();
        assert!(json.contains(r#""gpuBackend":"metal""#));
    }

    #[test]
    fn official_profile_is_added_but_not_forced() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        let old = r#"{"schemaVersion":4,"sdcppDir":"D:\\sd","activeProfile":"uc","profiles":[{"id":"uc","displayName":"UC","diffusionModel":"D:\\sd\\uc.gguf"}]}"#;
        std::fs::write(&p, old).unwrap();
        let c = AppConfig::load_from(&p);
        assert_eq!(c.active_profile, "uc", "the user's choice stays active");
        let off = c
            .profiles
            .iter()
            .find(|p| p.id == OFFICIAL_PROFILE_ID)
            .unwrap();
        // Catalog paths are joined per component, so the separator is the platform's own.
        let sd =
            |f: &str| crate::catalog::join_rel(Path::new(r"D:\sd"), &format!("models/qwen21/{f}"));
        assert_eq!(off.diffusion_model, sd("qwen-image-2.1-turbo-Q4_K_M.gguf"));
        // Saved again, nothing is added twice.
        c.save_to(&p).unwrap();
        assert_eq!(AppConfig::load_from(&p).profiles.len(), 2);
        // A file without profiles uses its own folder and preset.
        std::fs::write(&p, r#"{"sdcppDir":"D:\\sd","hardwarePreset":"24gb"}"#).unwrap();
        let c = AppConfig::load_from(&p);
        assert_eq!(
            c.profile().diffusion_model,
            sd("qwen-image-2.1-turbo-Q4_K_M.gguf")
        );
    }

    #[test]
    fn old_folders_move_to_the_new_name() {
        let base = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(base.path().join("QwenLocalStudio").join("inputs")).unwrap();
        std::fs::write(
            base.path().join("QwenLocalStudio").join("gallery.db"),
            b"db",
        )
        .unwrap();
        let d = migrate_dir(base.path(), "QwenLocalStudio", "KokonData");
        assert_eq!(d, base.path().join("KokonData"));
        assert!(d.join("gallery.db").is_file() && !base.path().join("QwenLocalStudio").exists());
        // Once moved, nothing happens again; a fresh install just gets the new name.
        assert_eq!(migrate_dir(base.path(), "QwenLocalStudio", "KokonData"), d);
        assert_eq!(
            migrate_dir(base.path(), "Missing", "New"),
            base.path().join("New")
        );
        // Model paths inside the moved folder follow it; others stay.
        let (old, new) = (base.path().join("QwenLocalStudio"), d.clone());
        let mut c = AppConfig::default();
        c.sdcpp_dir = old.join("sdcpp");
        c.normalize();
        c.profiles.push(ModelProfile {
            id: "mine".into(),
            diffusion_model: PathBuf::from(r"C:\AI\sdcpp\x.gguf"),
            ..ModelProfile::default()
        });
        c.relocate_paths(&old, &new);
        assert_eq!(c.sdcpp_dir, new.join("sdcpp"));
        assert!(c.profile().diffusion_model.starts_with(new.join("sdcpp")));
        assert_eq!(
            c.profiles[1].diffusion_model,
            PathBuf::from(r"C:\AI\sdcpp\x.gguf")
        );
    }

    #[test]
    fn schema_8_migration() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        let old = r#"{"schemaVersion":7,"sdcppDir":"D:\\sd","upscalersDir":"E:\\esrgan","upscalerModel":"4x_NMKD-Superscale-SP_178000_G","upscaleTileSize":256}"#;
        std::fs::write(&p, old).unwrap();
        let c = AppConfig::load_from(&p);
        assert_eq!(c.schema_version, SCHEMA_VERSION);
        assert_eq!(
            c.upscale_tile_size, 0,
            "ESRGAN tile sizes reset to automatic"
        );
        assert_eq!(
            c.upscalers_dir(),
            crate::catalog::join_rel(Path::new(r"D:\sd"), "models/upscalers"),
            "the custom folder is no longer used"
        );
        assert_eq!(
            c.upscaler_model, "4x_NMKD-Superscale-SP_178000_G",
            "the model choice is kept"
        );
        assert!(
            !serde_json::to_string(&c).unwrap().contains("upscalersDir"),
            "the folder key is dropped on save"
        );
        std::fs::write(&p, r#"{"schemaVersion":7,"upscalerModel":"4x-UltraSharp"}"#).unwrap();
        assert_eq!(
            AppConfig::load_from(&p).upscaler_model,
            DEFAULT_UPSCALER,
            "0.9.0's default moves to the new one"
        );
        // A tile size chosen after the change is kept.
        std::fs::write(&p, r#"{"schemaVersion":8,"upscaleTileSize":512}"#).unwrap();
        assert_eq!(AppConfig::load_from(&p).upscale_tile_size, 512);
    }

    #[test]
    fn schema_17_migration() {
        // The cut (task-031): a schema-16 file with the desktop-app fields reads, migrates
        // through 17 and on to the current schema, and keeps the fields as dormant values.
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        let old = r#"{"schemaVersion":16,"hardwarePreset":"8gb","macEngine":true,"serverPort":7860,"keepServerRunning":true,"idleUnloadMinutes":7}"#;
        std::fs::write(&p, old).unwrap();
        let c = AppConfig::load_from(&p);
        assert_eq!(c.schema_version, SCHEMA_VERSION);
        assert_eq!(c.hardware_preset, "8gb", "dormant: read, no effect");
        assert!(c.mac_engine);
        assert_eq!(c.server_port, 7860);
        assert!(c.keep_server_running);
        assert_eq!(c.idle_unload_minutes, 7);
    }

    #[test]
    fn schema_19_picker_entry_capabilities_roundtrip() {
        // task-042: the picker entry declares its resolution list and whether it
        // accepts a painted mask (deployment data). The H3 entry carries both;
        // the other entry keeps the class defaults (None).
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        let old = r#"{"schemaVersion":19,"models":[{"label":"H3","model":"kokon-h3-image","modelName":"m.gguf","resolutions":["auto","1k","2k","4k"],"supportsInpaint":false},{"label":"T","model":"t","modelName":"t.gguf"}]}"#;
        std::fs::write(&p, old).unwrap();
        let c = AppConfig::load_from(&p);
        assert_eq!(c.schema_version, SCHEMA_VERSION);
        let h3 = c.models.iter().find(|m| m.model == "kokon-h3-image").unwrap();
        let want = vec![
            crate::planner::ResolutionMode::Auto,
            crate::planner::ResolutionMode::K1,
            crate::planner::ResolutionMode::K2,
            crate::planner::ResolutionMode::K4,
        ];
        assert_eq!(h3.resolutions, Some(want));
        assert_eq!(h3.supports_inpaint, Some(false));
        let t = c.models.iter().find(|m| m.model == "t").unwrap();
        assert!(t.resolutions.is_none());
        assert!(t.supports_inpaint.is_none());
        // The save carries both on the H3 entry, and the other entry stays silent on them.
        let saved = serde_json::to_string(&c).unwrap();
        assert!(saved.contains("\"supportsInpaint\":false"));
        assert!(saved.contains("\"resolutions\":[\"auto\",\"1k\",\"2k\",\"4k\"]"));
        let v: serde_json::Value = serde_json::from_str(&saved).unwrap();
        let t = v["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["model"] == "t")
            .unwrap();
        assert!(t.get("supportsInpaint").is_none());
        assert!(t.get("resolutions").is_none());
    }

    #[test]
    fn schema_18_migration() {
        // task-032: a schema-17 file (the last shape of the cut) reads, bumps to the
        // current schema, and changes nothing else: the migration only marks that the
        // project list now lives in the database (the file stays a read-only export for
        // this one version, D-032-1).
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        let old = r#"{"schemaVersion":17,"externalEngine":{"gateway":"http://gw","model":"m","modelName":"m.gguf"}}"#;
        std::fs::write(&p, old).unwrap();
        let c = AppConfig::load_from(&p);
        assert_eq!(c.schema_version, SCHEMA_VERSION, "the load bumps a 17 file to the current schema");
        assert_eq!(c.external_engine.as_ref().unwrap().model, "m");
        let saved = serde_json::to_string(&c).unwrap();
        assert!(
            saved.contains(&format!("\"schemaVersion\":{SCHEMA_VERSION}")),
            "the load migrated it, the save writes the current schema"
        );
    }

    /// task-044 / D-044-12: the door's own measured VAE tile (256 px, clean; larger
    /// chunks mesh) wins over the configured 768 for planning and for what the request
    /// tells the server — from the model row's pin (the active model's), or the
    /// engine-level one; and a model row's own size row (the makers' card data)
    /// parses out of the config, not the code.
    #[test]
    fn the_external_engine_pins_the_door_vae_tile() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        std::fs::write(
            &p,
            &format!(
                r#"{{"schemaVersion":{SCHEMA_VERSION},"vaeTileSize":768,"externalEngine":{{"gateway":"http://gw","model":"m","modelName":"m.gguf"}},"models":[{{"label":"M","model":"m","modelName":"m.gguf","vaeTileSize":256,"recommendedSettings":{{"sampler":"euler","area_fast":4194304,"area_balanced":8388608,"area_quality":16777216,"align":32,"max_side":4096,"max_references":16,"buckets":false,"measured_peak_mib":23552}}}}]}}"#
            ),
        )
        .unwrap();
        let c = AppConfig::load_from(&p);
        assert_eq!(c.effective_vae_tile_size(), 256, "the model row's pin wins over the box's for planning");
        // The model's own size row rides in the config data.
        let m = &c.models[0];
        let row = m.recommended_settings.as_ref().expect("the model row carries its own size row");
        assert_eq!((row.area_fast, row.area_balanced, row.area_quality), (4194304, 8388608, 16777216));
        assert_eq!((row.align, row.max_side, row.max_references, row.buckets), (32, 4096, 16, false));
        assert_eq!(row.measured_peak_mib, Some(23552));
        // No pin: the box's configured size stands.
        std::fs::write(
            &p,
            &format!(r#"{{"schemaVersion":{SCHEMA_VERSION},"vaeTileSize":768,"externalEngine":{{"gateway":"http://gw","model":"m","modelName":"m.gguf"}}}}"#),
        )
        .unwrap();
        let c = AppConfig::load_from(&p);
        assert_eq!(c.effective_vae_tile_size(), 768);
    }

    #[test]
    fn a_stock_config_cannot_boot_the_box() {
        // task-031: without an external engine there is nothing to adopt — the boot
        // guard says so plainly instead of failing per job.
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        std::fs::write(&p, r#"{"schemaVersion":17}"#).unwrap();
        let c = AppConfig::load_from(&p);
        let e = c.require_external_engine().unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidConfig);
        assert!(e.to_string().contains("external engine"), "{:?}", e);

        let mut ok = AppConfig::default();
        ok.external_engine = Some(crate::config::ExternalEngine { vae_tile_size: None, upscalers_dir: None,
            gateway: "http://127.0.0.1:8081/upstream".into(),
            api_key: String::new(),
            model: "kokon-qwen-image-2.1-full".into(),
            model_name: String::new(),
            sample: serde_json::json!({}),
            vlm: None,
            vlm_vision: None,
            prompt_bundle: String::new(),
        });
        assert!(ok.require_external_engine().is_ok());
    }

    #[test]
    fn idle_unload_default_moves_to_10() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        std::fs::write(&p, r#"{"schemaVersion":10,"idleUnloadMinutes":15}"#).unwrap();
        assert_eq!(AppConfig::load_from(&p).idle_unload_minutes, 10, "the old default moves");
        std::fs::write(&p, r#"{"schemaVersion":10,"idleUnloadMinutes":45}"#).unwrap();
        assert_eq!(AppConfig::load_from(&p).idle_unload_minutes, 45, "a value set by hand stays");
        std::fs::write(&p, r#"{"schemaVersion":10,"idleUnloadMinutes":0}"#).unwrap();
        assert_eq!(AppConfig::load_from(&p).idle_unload_minutes, 0, "turned off stays off");
        std::fs::write(&p, r#"{"schemaVersion":11,"idleUnloadMinutes":15}"#).unwrap();
        assert_eq!(AppConfig::load_from(&p).idle_unload_minutes, 15, "15 chosen after the change stays");
        assert_eq!(AppConfig::default().idle_unload_minutes, 10);
    }

    #[test]
    fn schema_migration_composition_box_config() {
        // The live box config (task-030): schema 15, multiUser on, the fork-era idle default
        // (15), external engine. 0.12.1's <11 idle step (15 -> 10) must not misfire on it —
        // a value in a config this new is not the old default — and nothing else moves.
        // (In external mode the value is inert anyway: the gateway's TTL is the authority, D-030-2.)
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        std::fs::write(&p, r#"{"schemaVersion":15,"multiUser":true,"idleUnloadMinutes":15,"externalEngine":{"gateway":"http://gw","model":"a","modelName":"a.gguf"}}"#).unwrap();
        let c = AppConfig::load_from(&p);
        assert_eq!(c.schema_version, SCHEMA_VERSION);
        assert_eq!(c.idle_unload_minutes, 15, "the <11 step cannot misfire on a schema-15 config");
        assert!(c.multi_user);
        assert!(c.external_engine.is_some());
        assert!(!c.project_folders, "the new 0.12.1 field defaults to off");
        // A pre-0.12.1 config (schema 10) still gets the upstream 15 -> 10 migration.
        std::fs::write(&p, r#"{"schemaVersion":10,"idleUnloadMinutes":15}"#).unwrap();
        assert_eq!(AppConfig::load_from(&p).idle_unload_minutes, 10);
    }

    #[test]
    fn schema_12_renames_flavors_to_models() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        let old = r#"{"schemaVersion":11,"externalEngine":{"gateway":"http://gw","model":"a","modelName":"a.gguf"},
            "flavors":[{"label":"Fast","model":"a","modelName":"a.gguf"},{"label":"Quality","sub":"slower","model":"b","modelName":"b.gguf"}]}"#;
        std::fs::write(&p, old).unwrap();
        let c = AppConfig::load_from(&p);
        assert_eq!(c.schema_version, SCHEMA_VERSION);
        assert_eq!(c.models.len(), 2, "the old `flavors` key is still read");
        assert_eq!(c.models[0].label, "Fast");
        assert_eq!(c.models[1].sub.as_deref(), Some("slower"));
        let saved = serde_json::to_string(&c).unwrap();
        assert!(
            saved.contains("\"models\"") && !saved.contains("\"flavors\""),
            "the new key is written on save"
        );
    }

    #[test]
    fn schema_13_adds_vlm_and_prompt_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        // A schema-12 file with no new keys reads clean and gets the current
        // schema (14); the new keys stay out of the saved JSON until set.
        let old = r#"{"schemaVersion":12,"externalEngine":{"gateway":"http://gw","model":"a","modelName":"a.gguf"},
            "models":[{"label":"Klein","model":"kokon-klein","modelName":"klein-Q8_0.gguf"}]}"#;
        std::fs::write(&p, old).unwrap();
        let c = AppConfig::load_from(&p);
        assert_eq!(c.schema_version, SCHEMA_VERSION);
        assert_eq!(c.models[0].vlm, None);
        assert_eq!(c.models[0].vlm_vision, None);
        assert_eq!(c.models[0].prompt_bundle, "");
        assert_eq!(c.models[0].gateway, None);
        assert_eq!(
            c.external_engine.as_ref().unwrap().api_key,
            "",
            "no apiKey in the file: keyless gateway"
        );
        let saved = serde_json::to_string(&c).unwrap();
        assert!(!saved.contains("\"vlm\""), "unset sub-entries stay out of the JSON");
        assert!(!saved.contains("\"vlmVision\""), "the second door stays out until named");

        // Set: the new surface round-trips (per-model and on the active engine).
        let mut c = AppConfig::load_from(&p);
        c.models[0].gateway = Some("http://other-gw".into());
        c.models[0].vlm = Some(VlmEndpoint {
            entrypoint: "http://127.0.0.1:8081/upstream/kokon-pup-flux-image-3-klein".into(),
            model: "q35".into(),
            api_key: "key-1".into(),
        });
        c.models[0].prompt_bundle = "bfl-klein".into();
        c.external_engine.as_mut().unwrap().vlm = c.models[0].vlm.clone();
        c.external_engine.as_mut().unwrap().prompt_bundle = "bfl-klein".into();
        c.external_engine.as_mut().unwrap().api_key = "gw-key".into();
        std::fs::write(&p, serde_json::to_string(&c).unwrap()).unwrap();
        let mut r = AppConfig::load_from(&p);
        let m = &r.models[0];
        assert_eq!(m.gateway.as_deref(), Some("http://other-gw"));
        assert_eq!(m.vlm.as_ref().unwrap().entrypoint, "http://127.0.0.1:8081/upstream/kokon-pup-flux-image-3-klein");
        assert_eq!(m.vlm.as_ref().unwrap().api_key, "key-1");
        assert_eq!(m.prompt_bundle, "bfl-klein");
        assert_eq!(r.external_engine.as_ref().unwrap().vlm, m.vlm);
        assert_eq!(r.external_engine.as_ref().unwrap().prompt_bundle, "bfl-klein");
        assert_eq!(r.external_engine.as_ref().unwrap().api_key, "gw-key");
        assert_eq!(r.engine_api_key().as_deref(), Some("gw-key"));
        assert_eq!(r.engine_api_key().filter(|k| k.is_empty()), None, "blank key = keyless");
        r.external_engine.as_mut().unwrap().api_key = "   ".into();
        assert_eq!(r.engine_api_key(), None);
    }

    #[test]
    fn schema_14_adds_vlm_vision_and_migrates_13_files() {
        // A schema-13 file (vlm set, no vlmVision) reads with the second door
        // unset and saves as 14; naming the door round-trips it on both levels.
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        let old = r#"{"schemaVersion":13,"externalEngine":{"gateway":"http://gw","model":"m","modelName":"m.gguf",
            "vlm":{"entrypoint":"http://127.0.0.1:8081/upstream/pup","model":"pup"}},
            "models":[{"label":"T","model":"m","modelName":"m.gguf",
            "vlm":{"entrypoint":"http://127.0.0.1:8081/upstream/pup","model":"pup"}}]}"#;
        std::fs::write(&p, old).unwrap();
        let mut c = AppConfig::load_from(&p);
        assert_eq!(c.schema_version, SCHEMA_VERSION);
        assert_eq!(c.models[0].vlm_vision, None);
        assert_eq!(c.external_engine.as_ref().unwrap().vlm_vision, None);
        let vision = VlmEndpoint {
            entrypoint: "http://127.0.0.1:8081/upstream/pup-i2i".into(),
            model: "pup-i2i".into(),
            api_key: String::new(),
        };
        c.models[0].vlm_vision = Some(vision.clone());
        c.external_engine.as_mut().unwrap().vlm_vision = Some(vision);
        let saved = serde_json::to_string(&c).unwrap();
        assert!(
            saved.contains(&format!("\"schemaVersion\":{SCHEMA_VERSION}")),
            "the load migrated it, the save writes the current schema"
        );
        assert!(saved.contains("\"vlmVision\""));
        std::fs::write(&p, &saved).unwrap();
        let r = AppConfig::load_from(&p);
        assert_eq!(r.models[0].vlm_vision.as_ref().unwrap().entrypoint, "http://127.0.0.1:8081/upstream/pup-i2i");
        assert_eq!(r.models[0].vlm.as_ref().unwrap().entrypoint, "http://127.0.0.1:8081/upstream/pup");
        assert_eq!(r.external_engine.as_ref().unwrap().vlm_vision, r.models[0].vlm_vision);
    }

    #[test]
    fn schema_16_adds_the_vision_door_and_migrates_15_files() {
        // A schema-15 file (the last shape before the lab's GGUF door) reads with the
        // door unset; naming it round-trips. An absent field must never read as a
        // half-configured door (the ladder treats absent as "no door", D-037-12).
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        let old = r#"{"schemaVersion":15,"externalEngine":{"gateway":"http://gw","model":"m","modelName":"m.gguf"}}"#;
        std::fs::write(&p, old).unwrap();
        let c = AppConfig::load_from(&p);
        assert_eq!(c.schema_version, SCHEMA_VERSION);
        assert!(c.vision_engine.is_none());
        assert!(c.vision_engine().is_none());
        let mut c = c;
        c.vision_engine = Some(VisionEngine {
            gateway: "http://127.0.0.1:8081/upstream".into(),
            api_key: "k".into(),
            door: "kokon-vision".into(),
        });
        let saved = serde_json::to_string(&c).unwrap();
        assert!(saved.contains("\"visionEngine\""));
        assert!(saved.contains("\"door\":\"kokon-vision\""));
        std::fs::write(&p, &saved).unwrap();
        let r = AppConfig::load_from(&p);
        assert_eq!(r.vision_engine.as_ref().unwrap().door, "kokon-vision");
        // A named door must name both its gateway and its id, or it is not a door:
        // the accessor is what the ladder and the status endpoint read.
        let mut c = AppConfig::default();
        c.vision_engine = Some(VisionEngine {
            gateway: String::new(),
            api_key: String::new(),
            door: String::new(),
        });
        assert!(c.vision_engine().is_none());
    }

    #[test]
    fn absorb_secrets_keeps_and_inherits_the_vision_door() {
        // The stock UI carries no vlmVision field: a save or switch that arrives
        // without one keeps the stored endpoint (an empty-keyed one inherits the
        // stored key); an explicit incoming one wins.
        let stored = AppConfig::default();
        let mut stored = stored;
        stored.models = vec![ExternalModel {
            label: "T".into(),
            sub: None,
            model: "m-t".into(),
            model_name: "model.gguf".into(),
            sample: serde_json::json!({}),
            gateway: None,
            vlm: Some(VlmEndpoint {
                entrypoint: "http://127.0.0.1:8081/upstream/door-t2i".into(),
                model: "door-t2i".into(),
                api_key: "k1".into(),
            }),
            vlm_vision: Some(VlmEndpoint {
                entrypoint: "http://127.0.0.1:8081/upstream/door-i2i".into(),
                model: "door-i2i".into(),
                api_key: "k2".into(),
            }),
            prompt_bundle: "b".into(),
            ..Default::default()
        }];
        // (1) Incoming without a vision door keeps the stored one, key included.
        let mut incoming = stored.clone();
        incoming.models[0].vlm_vision = None;
        incoming.absorb_secrets(&stored);
        assert_eq!(incoming.models[0].vlm_vision.as_ref().unwrap().entrypoint, "http://127.0.0.1:8081/upstream/door-i2i");
        assert_eq!(incoming.models[0].vlm_vision.as_ref().unwrap().api_key, "k2");
        // (2) An incoming door with an empty key inherits the stored key.
        let mut incoming = stored.clone();
        incoming.models[0].vlm_vision = Some(VlmEndpoint {
            entrypoint: "http://127.0.0.1:8081/upstream/door-i2i".into(),
            model: "door-i2i".into(),
            api_key: String::new(),
        });
        incoming.absorb_secrets(&stored);
        assert_eq!(incoming.models[0].vlm_vision.as_ref().unwrap().api_key, "k2");
        // (3) An explicit incoming key wins.
        let mut incoming = stored.clone();
        incoming.models[0].vlm_vision = Some(VlmEndpoint {
            entrypoint: "http://127.0.0.1:8081/upstream/door-i2i".into(),
            model: "door-i2i".into(),
            api_key: "other".into(),
        });
        incoming.absorb_secrets(&stored);
        assert_eq!(incoming.models[0].vlm_vision.as_ref().unwrap().api_key, "other");
    }

    #[test]
    fn settings_save_round_trip_keeps_gateway_and_vlm_keys() {
        // The UI never shows the key fields: a settings save carries empty keys and must
        // not wipe the stored ones (the 2026-11-11 box incident; see `absorb_secrets`).
        let mut stored = AppConfig::default();
        stored.external_engine = Some(ExternalEngine { vae_tile_size: None, upscalers_dir: None,
            gateway: "http://127.0.0.1:8081/upstream".into(),
            api_key: "gw-key".into(),
            model: "m-turbo".into(),
            model_name: "model.gguf".into(),
            sample: serde_json::json!({}),
            vlm: Some(VlmEndpoint {
                entrypoint: "http://127.0.0.1:8081/upstream/pup".into(),
                model: "q35".into(),
                api_key: "vlm-key".into(),
            }),
            vlm_vision: None,
            prompt_bundle: String::new(),
        });
        stored.models = vec![
            ExternalModel {
                label: "Turbo".into(),
                sub: None,
                model: "m-turbo".into(),
                model_name: "model.gguf".into(),
                sample: serde_json::json!({}),
                gateway: None,
                vlm: stored.external_engine.as_ref().unwrap().vlm.clone(),
                vlm_vision: None,
                prompt_bundle: String::new(),
                ..Default::default()
            },
            ExternalModel {
                label: "Full".into(),
                sub: None,
                model: "m-full".into(),
                model_name: "model.gguf".into(),
                sample: serde_json::json!({}),
                gateway: None,
                vlm: None,
                vlm_vision: None,
                prompt_bundle: String::new(),
                ..Default::default()
            },
        ];

        // The incoming config as the UI saves it: same pipelines, no keys.
        let mut incoming = stored.clone();
        incoming.external_engine.as_mut().unwrap().api_key = String::new();
        incoming.models[0].vlm.as_mut().unwrap().api_key = String::new();
        incoming.absorb_secrets(&stored);
        assert_eq!(incoming.external_engine.as_ref().unwrap().api_key, "gw-key");
        assert_eq!(incoming.models[0].vlm.as_ref().unwrap().api_key, "vlm-key");

        // A non-empty incoming key is deliberate and stays.
        let mut explicit = stored.clone();
        explicit.external_engine.as_mut().unwrap().api_key = "new-key".into();
        explicit.absorb_secrets(&stored);
        assert_eq!(explicit.external_engine.as_ref().unwrap().api_key, "new-key");

        // No external engine in the incoming config: nothing to keep, none invented.
        let mut none = stored.clone();
        none.external_engine = None;
        none.absorb_secrets(&stored);
        assert_eq!(none.external_engine, None);
    }

    #[test]
    fn model_switch_inherits_shared_vlm_and_keeps_same_family_bundle() {
        // 2026-11-12 box: the picker replaces the active externalEngine wholesale.
        // A BFL entry that carries neither a vlm nor a bundle must inherit the
        // stored VLM (deployment-level) and a same-family bundle, and the
        // enhancer must stay "configured" so the UI's Prompt+ switch stays there.
        let vlm = VlmEndpoint {
            entrypoint: "http://127.0.0.1:8081/upstream/pup".into(),
            model: "q35".into(),
            api_key: String::new(),
        };
        let mut stored = AppConfig::default();
        stored.external_engine = Some(ExternalEngine { vae_tile_size: None, upscalers_dir: None,
            gateway: "http://127.0.0.1:8081/upstream".into(),
            api_key: "gw-key".into(),
            model: "m-klein-a".into(),
            model_name: "model.gguf".into(),
            sample: serde_json::json!({}),
            vlm: Some(vlm.clone()),
            vlm_vision: None,
            prompt_bundle: "pup".into(),
        });
        stored.models = vec![
            ExternalModel {
                label: "Klein".into(),
                sub: None,
                model: "m-klein-a".into(),
                model_name: "model.gguf".into(),
                sample: serde_json::json!({}),
                gateway: None,
                vlm: Some(vlm.clone()),
                vlm_vision: None,
                prompt_bundle: "pup".into(),
                ..Default::default()
            },
            ExternalModel {
                label: "Klein B".into(),
                sub: None,
                model: "m-klein-b".into(),
                model_name: "model.gguf".into(),
                sample: serde_json::json!({}),
                gateway: None,
                vlm: None,
                vlm_vision: None,
                prompt_bundle: String::new(),
                ..Default::default()
            },
        ];

        // Switch to the entry that carries neither: VLM and bundle are inherited.
        let mut incoming = stored.clone();
        incoming.external_engine = Some(ExternalEngine { vae_tile_size: None, upscalers_dir: None,
            gateway: "http://127.0.0.1:8081/upstream".into(),
            api_key: "gw-key".into(),
            model: "m-klein-b".into(),
            model_name: "model.gguf".into(),
            sample: serde_json::json!({}),
            vlm: None,
            vlm_vision: None,
            prompt_bundle: String::new(),
        });
        incoming.absorb_secrets(&stored);
        let e = incoming.external_engine.as_ref().unwrap();
        assert_eq!(e.vlm.as_ref().unwrap().model, "q35");
        assert_eq!(e.prompt_bundle, "pup");
        assert!(incoming.external_enhancer_configured());

        // A cross-family switch must not drag the other family's bundle over:
        // the empty value stands and the job fails explicitly instead of
        // writing wrong captions.
        let mut cross = stored.clone();
        cross.external_engine = Some(ExternalEngine { vae_tile_size: None, upscalers_dir: None,
            gateway: "http://127.0.0.1:8081/upstream".into(),
            api_key: "gw-key".into(),
            model: "m-qwen".into(),
            model_name: "model.gguf".into(),
            sample: serde_json::json!({}),
            vlm: Some(vlm.clone()),
            vlm_vision: None,
            prompt_bundle: "pup-qwen".into(),
        });
        let mut to_qwen = cross.clone();
        to_qwen.external_engine = Some(ExternalEngine { vae_tile_size: None, upscalers_dir: None,
            gateway: "http://127.0.0.1:8081/upstream".into(),
            api_key: "gw-key".into(),
            model: "m-klein-a".into(),
            model_name: "model.gguf".into(),
            sample: serde_json::json!({}),
            vlm: None,
            vlm_vision: None,
            prompt_bundle: String::new(),
        });
        to_qwen.absorb_secrets(&cross);
        let e = to_qwen.external_engine.as_ref().unwrap();
        assert_eq!(e.prompt_bundle, String::new());
        assert_eq!(e.vlm.as_ref().unwrap().model, "q35");
    }

    #[test]
    fn external_enhancer_configured_follows_the_job_routing() {
        // Mirrors the job path (engine.rs): a per-model vlm, or a shared vlm for
        // a BFL model, makes the enhancer available; anything else is not.
        let vlm = VlmEndpoint {
            entrypoint: "http://127.0.0.1:8081/upstream/pup".into(),
            model: "q35".into(),
            api_key: String::new(),
        };
        let stock = AppConfig::default();
        assert!(!stock.external_enhancer_configured());

        let mut ext = stock.clone();
        ext.external_engine = Some(ExternalEngine { vae_tile_size: None, upscalers_dir: None,
            gateway: "http://127.0.0.1:8081/upstream".into(),
            api_key: String::new(),
            model: "m-klein".into(),
            model_name: "model.gguf".into(),
            sample: serde_json::json!({}),
            vlm: None,
            vlm_vision: None,
            prompt_bundle: "pup".into(),
        });
        assert!(!ext.external_enhancer_configured());

        ext.external_engine.as_mut().unwrap().vlm = Some(vlm.clone());
        assert!(ext.external_enhancer_configured());

        // A non-BFL model is reached through its own per-model vlm instead.
        let mut per_model = ext.clone();
        per_model.external_engine.as_mut().unwrap().model = "m-other".into();
        per_model.external_engine.as_mut().unwrap().vlm = None;
        per_model.models = vec![ExternalModel {
            label: "Other".into(),
            sub: None,
            model: "m-other".into(),
            model_name: "model.gguf".into(),
            sample: serde_json::json!({}),
            gateway: None,
            vlm: Some(vlm),
            vlm_vision: None,
            prompt_bundle: String::new(),
            ..Default::default()
        }];
        assert!(per_model.external_enhancer_configured());
    }

    #[test]
    fn pipelines_resolve_engine_and_vlm_from_config() {
        // The three pipelines of a fresh deployment: klein (its own gateway
        // + a keyed VLM + a bundled prompt set), qwen-full (the service-wide
        // gateway, a keyless VLM, a path override), qwen-turbo (service-wide
        // gateway, no upsampler, no bundle). Nothing about where any of
        // them lives is a constant in the code.
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = AppConfig::default();
        let gw = "http://127.0.0.1:8081";
        cfg.external_engine = Some(ExternalEngine { vae_tile_size: None, upscalers_dir: None,
            gateway: gw.into(),
            api_key: String::new(),
            model: "kokon-turbo".into(),
            model_name: "turbo.gguf".into(),
            sample: serde_json::json!({}),
            vlm: None,
            vlm_vision: None,
            prompt_bundle: String::new(),
        });
        cfg.models = vec![
            ExternalModel {
                label: "klein".into(),
                sub: None,
                model: "kokon-klein".into(),
                model_name: "klein.gguf".into(),
                sample: serde_json::json!({"steps": 16}),
                gateway: Some("http://10.0.0.2:8081".into()),
                vlm: Some(VlmEndpoint {
                    entrypoint: "http://127.0.0.1:8081/upstream/kokon-pup-flux-image-3-klein".into(),
                    model: "pup".into(),
                    api_key: "pup-key".into(),
                }),
                vlm_vision: None,
                prompt_bundle: "bfl-klein".into(),
                ..Default::default()
            },
            ExternalModel {
                label: "qwen-full".into(),
                sub: None,
                model: "kokon-full".into(),
                model_name: "full.gguf".into(),
                sample: serde_json::json!({"steps": 20}),
                gateway: None,
                vlm: Some(VlmEndpoint {
                    entrypoint: "http://127.0.0.1:8081/upstream/kokon-pup-flux-image-3-klein".into(),
                    model: "pup".into(),
                    api_key: String::new(),
                }),
                vlm_vision: None,
                prompt_bundle: "prompts/qwen".into(),
                ..Default::default()
            },
            ExternalModel {
                label: "qwen-turbo".into(),
                sub: None,
                model: "kokon-turbo".into(),
                model_name: "turbo.gguf".into(),
                sample: serde_json::json!({}),
                gateway: None,
                vlm: None,
                vlm_vision: None,
                prompt_bundle: String::new(),
                ..Default::default()
            },
        ];

        // Engine entrypoints: override vs service-wide default.
        assert_eq!(cfg.models[0].engine_gateway(gw), "http://10.0.0.2:8081");
        assert_eq!(cfg.models[1].engine_gateway(gw), gw);
        assert_eq!(cfg.models[2].engine_gateway(gw), gw);

        // VLM endpoints: present (keyed / keyless) or absent.
        let (e, m, k) = match &cfg.models[0].vlm {
            Some(v) => (v.entrypoint.as_str(), v.model.as_str(), v.api_key.as_str()),
            None => panic!("klein pipeline has no VLM"),
        };
        assert_eq!((e, m, k), ("http://127.0.0.1:8081/upstream/kokon-pup-flux-image-3-klein", "pup", "pup-key"));
        assert_eq!(cfg.models[1].vlm.as_ref().unwrap().api_key, "", "keyless sidecar");
        assert_eq!(cfg.models[2].vlm, None);

        // Prompt bundles: bundled id, path override, none.
        let base = dir.path();
        assert_eq!(
            resolve_prompt_bundle("bfl-klein", base),
            Some(base.join("assets").join("bfl-klein"))
        );
        assert_eq!(
            resolve_prompt_bundle("prompts/qwen", base),
            Some(base.join("prompts").join("qwen"))
        );
        assert_eq!(
            resolve_prompt_bundle("/abs/prompts", base),
            Some(PathBuf::from("/abs/prompts"))
        );
        assert_eq!(resolve_prompt_bundle("", base), None);
        assert_eq!(resolve_prompt_bundle("  ", base), None);
    }

    #[test]
    fn base_model_installs_move_to_turbo() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        let old = r#"{"schemaVersion":6,"sdcppDir":"D:\\sd","hardwarePreset":"24gb","activeProfile":"qwen-image-2.1","profiles":[
            {"id":"qwen-image-2.1","displayName":"Qwen-Image 2.1 Q8_0 (official)","diffusionModel":"D:\\sd\\models\\qwen21\\qwen-image-2.1-Q8_0.gguf","backendArgs":["--x"],
             "recommendedSettings":{"steps_fast":20,"steps_ultra":40,"cfg":1.0,"area_ultra":4194304,"area_fast":1048576}},
            {"id":"mine","diffusionModel":"D:\\sd\\mine.gguf","recommendedSettings":{"area_quality":1000000}}]}"#;
        std::fs::write(&p, old).unwrap();
        let c = AppConfig::load_from(&p);
        let off = c.profile();
        assert_eq!(
            off.diffusion_model,
            crate::catalog::join_rel(
                Path::new(r"D:\sd"),
                "models/qwen21/qwen-image-2.1-turbo-Q4_K_M.gguf"
            )
        );
        assert_eq!(off.display_name, "Qwen-Image 2.1 Turbo Q4_K_M (official)");
        assert_eq!(
            off.backend_args,
            vec!["--x".to_string()],
            "launch flags stay"
        );
        assert_eq!(off.recommended_settings, RecommendedSettings::default());
        let mine = c.profiles.iter().find(|p| p.id == "mine").unwrap();
        assert_eq!(
            mine.diffusion_model,
            PathBuf::from(r"D:\sd\mine.gguf"),
            "other profiles keep their model"
        );
        assert_eq!(mine.recommended_settings, RecommendedSettings::default());
        assert_eq!(c.schema_version, SCHEMA_VERSION);
    }

    #[test]
    fn upscaler_file_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = AppConfig::default();
        c.sdcpp_dir = dir.path().to_path_buf();
        c.upscaler_model = UPSCALER_CHOICES[0].0.into(); // the PC default (Macs: Lanczos)
        assert!(c.upscaler_file().is_none());
        std::fs::create_dir_all(c.upscalers_dir()).unwrap();
        let f = c.upscalers_dir().join("4xNomos2_hq_mosr.pth");
        std::fs::write(&f, b"partial").unwrap();
        assert!(
            c.upscaler_file().is_none(),
            "a partial file is not installed"
        );
        std::fs::File::create(&f)
            .unwrap()
            .set_len(crate::catalog::UPSCALER.size)
            .unwrap();
        assert_eq!(
            c.upscaler().unwrap(),
            ("4xNomos2_hq_mosr".to_string(), f.clone()),
            "the chosen model is missing: the bundled MoSR runs"
        );
        let ss = c.upscalers_dir().join("4x_NMKD-Superscale-SP_178000_G.pth");
        std::fs::write(&ss, b"x").unwrap();
        assert_eq!(
            c.upscaler().unwrap(),
            ("4x_NMKD-Superscale-SP_178000_G".to_string(), ss)
        );
        c.upscaler_model = "4xNomos2_hq_mosr".into();
        assert_eq!(c.upscaler_file().unwrap(), f);
        c.upscaler_model = LANCZOS.into();
        assert_eq!(
            c.upscaler(),
            None,
            "a plain resize, even with models installed"
        );
        c.upscale_blend = 1.5;
        assert!(c.validate().is_err());
        // Older config files without the new fields keep loading with defaults.
        let old: AppConfig =
            serde_json::from_str(r#"{"serverPort": 41000, "vaeTileSize": 512}"#).unwrap();
        assert_eq!(old.profile().recommended_settings.area_quality, 2048 * 2048);
    }

    #[test]
    fn upscaler_name_depends_on_the_engine_box() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = AppConfig::default();
        c.sdcpp_dir = dir.path().to_path_buf();
        c.upscaler_model = "4x_NMKD-Superscale-SP_178000_G".into();
        assert_eq!(
            c.upscaler_name(),
            None,
            "bundled: no local file, nothing to plan with"
        );
        // The split box: the engine box holds the file, so the configured name stands
        // without a local copy (task-038, the 2026-11-23 Lanczos fallback).
        c.external_engine = Some(ExternalEngine { vae_tile_size: None, upscalers_dir: None,
            gateway: "http://127.0.0.1:8081/upstream".into(),
            api_key: String::new(),
            model: "m".into(),
            model_name: "model.gguf".into(),
            sample: serde_json::json!({}),
            vlm: None,
            vlm_vision: None,
            prompt_bundle: "pup".into(),
        });
        assert_eq!(
            c.upscaler_name().as_deref(),
            Some("4x_NMKD-Superscale-SP_178000_G"),
            "external: the name, no local file required"
        );
        c.upscaler_model = LANCZOS.into();
        assert_eq!(c.upscaler_name(), None, "a plain resize is a plain resize");
        c.external_engine = None;
        c.upscaler_model = "4x_NMKD-Superscale-SP_178000_G".into();
        std::fs::create_dir_all(c.upscalers_dir()).unwrap();
        let ss = c.upscalers_dir().join("4x_NMKD-Superscale-SP_178000_G.pth");
        std::fs::File::create(&ss)
            .unwrap()
            .set_len(crate::catalog::UPSCALER.size)
            .unwrap();
        assert_eq!(
            c.upscaler_name().as_deref(),
            Some("4x_NMKD-Superscale-SP_178000_G"),
            "bundled with the file: unchanged"
        );
    }

    #[test]
    fn roundtrip_and_partial_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut c = AppConfig::default();
        c.server_port = 40000;
        c.ui = serde_json::json!({"quality": "fast"});
        c.save_to(&path).unwrap();
        assert_eq!(AppConfig::load_from(&path), c);
        std::fs::write(&path, r#"{"serverPort": 41000}"#).unwrap();
        let p = AppConfig::load_from(&path);
        assert_eq!(p.server_port, 41000);
        assert_eq!(p.profiles.len(), 1);
        std::fs::write(&path, "\u{feff}{\"serverPort\": 42000}").unwrap();
        assert_eq!(
            AppConfig::load_from(&path).server_port,
            42000,
            "UTF-8 BOM accepted"
        );
        std::fs::write(&path, "{ broken").unwrap();
        assert_eq!(AppConfig::load_from(&path), AppConfig::default());
        assert!(path.with_extension("json.invalid").exists());
    }

    #[test]
    fn validation() {
        let mut c = AppConfig::default();
        c.service_port = c.server_port;
        assert!(c.validate().is_err());
        let mut c = AppConfig::default();
        c.remote_port = c.service_port;
        assert!(c.validate().is_err());
        let mut c = AppConfig::default();
        c.device = "cuda0; rm".into();
        assert!(c.validate().is_err());
        let mut c = AppConfig::default();
        assert!(c.validate().is_ok());
        c.profiles[0].recommended_settings.max_references = 0;
        assert!(c.validate().is_err(), "a zero reference cap would reject every edit");
    }

    /// A 0.10.2 config file (no network fields) loads with access from other devices off.
    #[test]
    fn config_from_0_10_2_keeps_network_access_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let old = r#"{"schemaVersion": 10, "serverPort": 39150, "servicePort": 39151, "setupComplete": true,
            "hardwarePreset": "16gb", "outputDir": "/home/me/Pictures/Kokon", "ui": {"quality": "balanced"}}"#;
        std::fs::write(&path, old).unwrap();
        let c = AppConfig::load_from(&path);
        assert!(!c.remote_access);
        assert_eq!(c.remote_port, DEFAULT_REMOTE_PORT);
        assert!(c.setup_complete);
        assert_eq!(c.output_dir, PathBuf::from("/home/me/Pictures/Kokon"));
        assert_eq!(c.ui["quality"], "balanced");
        assert!(c.validate().is_ok());
    }

    #[test]
    fn browser_saves_keep_the_computers_settings() {
        let current = AppConfig {
            remote_access: true,
            extra_server_args: vec!["--x".into()],
            ..AppConfig::default()
        };
        let mut sent = current.clone();
        sent.sdcpp_dir = PathBuf::from("/tmp/evil");
        sent.output_dir = PathBuf::from("/etc");
        sent.extra_server_args = vec!["--rpc".into()];
        sent.profiles[0].diffusion_model = PathBuf::from("/etc/passwd");
        sent.service_port = 40000;
        sent.remote_access = false;
        sent.remote_port = 40001;
        sent.flash_attention = !current.flash_attention;
        sent.keep_computer_settings(&current);
        let mut expected = current.clone();
        expected.flash_attention = sent.flash_attention;
        assert_eq!(sent, expected, "only the app setting changed");
    }
}
