import { describe, expect, it } from "vitest";
import {
  cutoutText,
  downloadIsFor,
  jobStepText,
  whatsNewDue,
  dayGroup, isGenericName, placeInCanvas, projectTitle, typedWords, withActionVerb,
  activeLoras, activeOverrides, buildRequest, enhancerApplies, composing, editing, reviewRequest, wantsPromptReview, toggleLora, MAX_LORAS, jobPercent, compareBase, composerFromRecord, diffPixels, emptyComposer, expansionPixels, expansionPreset, jobLabel, jobModelLabel, jobSecondsLeft, lutInfo, moveRef, needsPrompt, normalizeQuality, persistentAdvanced, pipelineSummary,
  planPipeline, remainingSeconds, sizeForWidth, timeAgo, upscaleRequest, upscaleTargets, versionLabels, type JobClock, type Ref,
  neighbourAfterRemoval, pageOutdated, previewIndex, starPromptDue, STAR_PROMPT_AFTER, formatBytes, formatDuration, installProgress, timelineLinks, undoTarget, aspectLabel, parseRatio, sizeForRatio, sizeForLongSide, expandToRatio, expandToSize, arcLayout,
  goneVersions, moreLikeThisRequest, MORE_LIKE_THIS, PREVIEW_SIDE, stageFitsPreview, viewerWantsFull,
  modelRequest, entryForModel, entryForGeneration, maxRefs, boxRows, movedBox, appendBoxTable, splitBoxTable, modelSupportsBoxes, modelSupportsInpaint, entrySupportsInpaint, resolutionOptions, qualityOptions, type BoxRow,
  upscaleVia,
} from "./logic";
import type { ExternalModel, GenerationRecord, InstallItem, JobView, LoraItem, Plan } from "./types";

const ref = (n: number): Ref => ({ key: `k${n}`, source: `input:${n}`, width: 100, height: 100, name: `r${n}` });

describe("references", () => {
  it("moves while preserving order of others", () => {
    const refs = [ref(1), ref(2), ref(3)];
    expect(moveRef(refs, 2, 0).map((r) => r.key)).toEqual(["k3", "k1", "k2"]);
    expect(moveRef(refs, 0, 2).map((r) => r.key)).toEqual(["k2", "k3", "k1"]);
    expect(moveRef(refs, 1, 1)).toBe(refs);
  });
});

describe("advanced overrides", () => {
  // What an older version saved after a CFG test (found in a real WebView profile).
  const saved = { batch_count: null, cfg: 4, flow_shift: null, hdr: false, output_format: "png" as const, refine: null, sampler: null, scheduler: null, steps: 20, strength: 1, vae_tiling: null };

  it("lists only the sampling overrides that are set", () => {
    // Steps, CFG and scheduler are fixed by Turbo: old values are dropped, never shown.
    expect(activeOverrides(saved)).toEqual(["Strength 1"]);
    expect(activeOverrides({ sampler: "heun" })).toEqual(["Sampler heun"]);
    expect(activeOverrides({ output_format: "webp", hdr: true, batch_count: 2 })).toEqual([]);
    expect(activeOverrides({})).toEqual([]);
    expect(activeOverrides({ reference_detail: "full" })).toEqual(["Reference full"]);
    expect(persistentAdvanced({ reference_detail: "full", output_format: "webp" })).toEqual({ output_format: "webp" });
    // Every new chat starts at the standard 1 MP reference, other settings carry over.
    expect(emptyComposer({ advanced: { reference_detail: "full", batch_count: 2 } }).advanced).toEqual({ batch_count: 2 });
  });

  it("keeps preferences but never persists sampling overrides", () => {
    expect(persistentAdvanced(saved)).toEqual({ hdr: false, output_format: "png" });
    expect(persistentAdvanced(undefined)).toEqual({});
    expect((emptyComposer({ advanced: persistentAdvanced(saved) }).advanced as Record<string, unknown>).cfg).toBeUndefined();
  });
});

describe("normalizeQuality", () => {
  it("maps older preset names", () => {
    expect(emptyComposer().quality).toBe("fast");
    expect(normalizeQuality("turbo")).toBe("fast");
    expect(normalizeQuality("ultra")).toBe("quality");
    expect(normalizeQuality("balanced")).toBe("balanced");
    expect(normalizeQuality(undefined, "quality")).toBe("quality");
    expect(emptyComposer({ quality: "turbo" as never }).quality).toBe("fast");
  });
});

describe("buildRequest", () => {
  it("text to image uses aspect, no images", () => {
    const c = { ...emptyComposer(), prompt: " a fox ", aspect: "16:9" };
    const r = buildRequest(c);
    expect(r.prompt).toBe("a fox");
    expect(r.images).toEqual([]);
    expect(r.aspect_ratio).toBe("16:9");
    expect(r.width).toBeNull();
  });
  it("keeps reference order and the chosen aspect for edits and combines", () => {
    const c = { ...emptyComposer(), prompt: "combine", refs: [ref(3), ref(1), ref(2)], aspect: "16:9" };
    const r = buildRequest(c);
    expect(r.images).toEqual(["input:3", "input:1", "input:2"]);
    expect(r.aspect_ratio).toBe("16:9");
  });
  it("coloured marks go with the mask, as an edit Prompt+ can write", () => {
    const plain = { ...emptyComposer(), prompt: "x", refs: [ref(1)], mask: { inputId: "m", refKey: "k1" }, inpaintAction: "remove" as const, enhance: true };
    expect(buildRequest(plain).marks).toBeUndefined();
    expect(needsPrompt(plain)).toBe(false);
    const marked = { ...plain, mask: { inputId: "m", refKey: "k1", marks: "k" } };
    const r = buildRequest(marked);
    expect([r.mask, r.marks, r.enhance]).toEqual(["input:m", "input:k", true]);
    expect(needsPrompt(marked)).toBe(true);
    // A mask of another image is not used, nor its marks.
    expect(buildRequest({ ...marked, mask: { ...marked.mask, refKey: "other" } }).marks).toBeUndefined();
  });
  it("inpaint and expand ignore the aspect", () => {
    const masked = { ...emptyComposer(), prompt: "x", refs: [ref(1)], mask: { inputId: "m", refKey: "k1" }, aspect: "16:9" };
    expect(buildRequest(masked).aspect_ratio).toBeNull();
    const expanded = { ...emptyComposer(), prompt: "x", refs: [ref(1)], outpaint: { left: 10, right: 10, top: 0, bottom: 0, units: "percent" as const }, aspect: "16:9" };
    expect(buildRequest(expanded).aspect_ratio).toBeNull();
  });
  it("mask only applies to the image it was painted on", () => {
    const c = { ...emptyComposer(), prompt: "x", refs: [ref(1)], mask: { inputId: "m", refKey: "k1" } };
    expect(buildRequest(c).mask).toBe("input:m");
    const moved = { ...c, refs: [ref(2), ref(1)] };
    expect(buildRequest(moved).mask).toBeNull();
  });
  it("sends the inpaint action with a valid mask only; removal needs no prompt", () => {
    const c = { ...emptyComposer(), prompt: "", refs: [ref(1)], mask: { inputId: "m", refKey: "k1" }, inpaintAction: "remove" as const };
    expect(buildRequest(c).inpaint_action).toBe("remove");
    expect(needsPrompt(c)).toBe(false);
    expect(needsPrompt({ ...c, inpaintAction: "add" })).toBe(true);
    const moved = { ...c, refs: [ref(2), ref(1)] };
    expect("inpaint_action" in buildRequest(moved)).toBe(false);
    expect(needsPrompt(moved)).toBe(true);
  });
  it("drops the mask for box models (no inpaint pass there) and degrades to an edit", () => {
    const c = { ...emptyComposer(), prompt: "take the handle off", refs: [ref(1)], mask: { inputId: "m", refKey: "k1" }, inpaintAction: "remove" as const };
    // The non-box path sends the mask as before.
    expect(buildRequest(c, undefined, "kokon-full").mask).toBe("input:m");
    // Klein has no inpaint pass: no mask, no action - the job stays an edit.
    const r = buildRequest(c, undefined, "kokon-klein");
    expect(r.mask).toBeNull();
    expect("inpaint_action" in r).toBe(false);
    expect(r.images).toEqual(["input:1"]);
    // The enhancer applies to that degraded edit, and needs a prompt like any edit.
    expect(enhancerApplies(c, "kokon-klein")).toBe(true);
    // 0.12: the Qwen painted area gets a prompt of its own too (in external mode the sidecar
    // VLM writes it); only a maskless upscale has no prompt.
    expect(enhancerApplies(c, "kokon-full")).toBe(true);
    expect(needsPrompt(c, "kokon-klein")).toBe(true);
  });
  it("boxes and inpaint are complementary per model", () => {
    expect(modelSupportsInpaint("kokon-klein")).toBe(false);
    expect(modelSupportsInpaint("kokon-full")).toBe(true);
    expect(modelSupportsInpaint(undefined)).toBe(true);
    expect(modelSupportsBoxes("kokon-klein") && modelSupportsInpaint("kokon-klein")).toBe(false);
  });
  it("custom resolution sends dimensions", () => {
    const c = { ...emptyComposer(), prompt: "x", resolution: "custom" as const, customWidth: 1280, customHeight: 720 };
    const r = buildRequest(c);
    expect([r.width, r.height]).toEqual([1280, 720]);
  });
  it("forced Create mode ignores attached images", () => {
    const c = { ...emptyComposer(), prompt: "x", refs: [ref(1)], mode: "generate" as const };
    expect(buildRequest(c).images).toEqual([]);
  });
  it("prompt enhancer: off by default, remembered, only for new images, edits and combines", () => {
    expect(emptyComposer().enhance).toBe(false);
    expect(emptyComposer({ enhance: true }).enhance).toBe(true);
    const off = { ...emptyComposer(), prompt: "un gatto" };
    expect("enhance" in buildRequest(off)).toBe(false);
    const on = { ...off, enhance: true };
    expect(buildRequest(on).enhance).toBe(true);
    expect(buildRequest({ ...on, refs: [ref(1), ref(2)] }).enhance).toBe(true);
    // A painted area and Expand too: Prompt+ writes what goes there inside Kokon's instruction.
    const masked = { ...on, refs: [ref(1)], mask: { inputId: "m", refKey: "k1" } };
    expect(buildRequest(masked).enhance).toBe(true);
    const expanded = { ...on, refs: [ref(1)], outpaint: { left: 10, right: 0, top: 0, bottom: 0, units: "percent" as const } };
    expect(buildRequest(expanded).enhance).toBe(true);
    expect(needsPrompt(expanded)).toBe(false);
  });
  it("each painted-area action puts its words at the start of the prompt; Remove is the default", () => {
    expect(emptyComposer().inpaintAction).toBe("remove");
    expect(withActionVerb("", "remove")).toBe("Remove ");
    expect(withActionVerb("Remove the lamp", "replace")).toBe("Replace with the lamp");
    expect(withActionVerb("Replace with a cat", "add")).toBe("Add a cat");
    expect(withActionVerb("a red sofa", "edit")).toBe("Change a red sofa");
    const area = { ...emptyComposer(), refs: [ref(1)], mask: { inputId: "m", refKey: "k1" }, enhance: true };
    // The action's words alone are nothing typed: Remove + Prompt+ has it written, Change still needs words.
    expect(typedWords({ ...area, prompt: "Remove " })).toBe("");
    expect(wantsPromptReview({ ...area, prompt: "Remove " })).toBe(true);
    expect(needsPrompt({ ...area, prompt: "Change ", inpaintAction: "edit" as const }) && !typedWords({ ...area, prompt: "Change ", inpaintAction: "edit" as const })).toBe(true);
    expect(typedWords({ ...area, prompt: "Remove the lamp" })).toBe("the lamp");
    // Not for a new image or an edit without a painted area.
    expect(typedWords({ ...emptyComposer(), prompt: "Add a hat" })).toBe("Add a hat");
  });
  it("Prompt+ Detailed goes with the request only while Prompt+ writes", () => {
    const c = { ...emptyComposer(), prompt: "un gatto", enhance: true, enhanceDetail: true };
    expect(buildRequest(c)).toMatchObject({ enhance: true, enhance_detail: true });
    expect(reviewRequest(c)).toMatchObject({ enhance_only: true, enhance_detail: true });
    expect("enhance_detail" in buildRequest({ ...c, enhanceDetail: false })).toBe(false);
    expect("enhance_detail" in buildRequest({ ...c, enhance: false })).toBe(false);
    // Already written: sent as it is.
    expect("enhance_detail" in buildRequest({ ...c, enhancedFrom: "un gatto" })).toBe(false);
  });
  it("nothing typed for a removal or Expand: Prompt+ writes it into the box first, once", () => {
    const remove = { ...emptyComposer(), enhance: true, enhanceReview: false, refs: [ref(1)], mask: { inputId: "m", refKey: "k1" }, inpaintAction: "remove" as const };
    expect(wantsPromptReview(remove)).toBe(true);
    expect(wantsPromptReview({ ...remove, enhance: false })).toBe(false);
    // Typed words follow the user's choice (write, or review first).
    expect(wantsPromptReview({ ...remove, prompt: "the lamp" })).toBe(false);
    expect(wantsPromptReview({ ...remove, prompt: "the lamp", enhanceReview: true })).toBe(true);
    // Written from nothing: sent as it is, not written again.
    const written = { ...remove, prompt: "the brass floor lamp on the left", enhancedFrom: "" };
    expect(wantsPromptReview(written)).toBe(false);
    expect(buildRequest(written)).toMatchObject({ enhanced_from: "" });
    expect("enhance" in buildRequest(written)).toBe(false);
    const expand = { ...emptyComposer(), enhance: true, refs: [ref(1)], outpaint: { left: 10, right: 0, top: 0, bottom: 0, units: "percent" as const } };
    expect(wantsPromptReview(expand)).toBe(true);
    // A change still needs words.
    expect(wantsPromptReview({ ...remove, inpaintAction: "edit" as const })).toBe(false);
  });
  it("reusing an enhanced result's settings gives the user's prompt with the enhancer on", () => {
    const g = { prompt: "A tabby cat sleeping on a sunlit windowsill.", original_prompt: "un gatto", references: [], mask_input_id: null, outpaint: null, quality: "fast", request: null } as unknown as GenerationRecord;
    const c = composerFromRecord(g, emptyComposer());
    expect([c.prompt, c.enhance]).toEqual(["un gatto", true]);
    const plain = composerFromRecord({ ...g, original_prompt: null }, { ...emptyComposer(), enhance: true });
    expect([plain.prompt, plain.enhance]).toEqual(["A tabby cat sleeping on a sunlit windowsill.", false]);
  });
  it("reusing the settings keeps a fixed seed and leaves a random one random", () => {
    const g = { prompt: "x", original_prompt: null, seed: 77, references: [], mask_input_id: null, outpaint: null, quality: "fast", request: { mode: "auto", seed: 42 } } as unknown as GenerationRecord;
    expect(composerFromRecord(g, emptyComposer()).seed).toBe(42);
    expect(composerFromRecord({ ...g, request: { mode: "auto", seed: null } } as unknown as GenerationRecord, emptyComposer()).seed).toBe(null);
  });
  it("New image with images makes a new image that uses them as references", () => {
    const c = { ...emptyComposer(), prompt: "lei che beve questo caffè", refs: [ref(1), ref(2)], create: true, aspect: "4:5" };
    expect(composing(c) && !editing(c)).toBe(true);
    const r = buildRequest(c);
    expect([r.mode, r.images, r.aspect_ratio]).toEqual(["compose", ["input:1", "input:2"], "4:5"]);
    // A mask or an expansion left from editing image 1 does not apply to a new image.
    const leftovers = { ...c, mask: { inputId: "m", refKey: "k1" }, outpaint: { left: 10, right: 0, top: 0, bottom: 0, units: "percent" as const } };
    const r2 = buildRequest({ ...leftovers, enhance: true });
    expect([r2.mask, r2.outpaint, r2.aspect_ratio, r2.enhance]).toEqual([null, null, "4:5", true]);
    // Without images it is text-to-image; editing sends the images as before.
    expect(buildRequest({ ...c, refs: [] }).mode).toBe("auto");
    expect(buildRequest({ ...c, create: false }).mode).toBe("auto");
    expect(editing({ ...c, create: false })).toBe(true);
  });
  it("reopening a result made from references goes back to New image with them", () => {
    const g = { prompt: "x", original_prompt: null, mode: "compose", references: [{ index: 0, input_id: "a", width: 10, height: 10 }], mask_input_id: null, outpaint: null, quality: "fast", request: { mode: "compose", images: ["input:a"] } } as unknown as GenerationRecord;
    const c = composerFromRecord(g, emptyComposer());
    expect([c.create, c.mode, buildRequest(c).mode]).toEqual([true, "auto", "compose"]);
  });
  it("Prompt+ review: Enter first writes the prompt into the box, then sends it as written", () => {
    expect(emptyComposer().enhanceReview).toBe(false);
    expect(emptyComposer({ enhanceReview: true }).enhanceReview).toBe(true);
    const c = { ...emptyComposer(), prompt: "un gatto", enhance: true, enhanceReview: true };
    expect(wantsPromptReview(c)).toBe(true);
    expect(wantsPromptReview({ ...c, enhanceReview: false })).toBe(false);
    expect(wantsPromptReview({ ...c, enhance: false })).toBe(false);
    expect(wantsPromptReview({ ...c, prompt: "  " })).toBe(false);
    // A painted area is written too (what goes there), as any edit.
    expect(wantsPromptReview({ ...c, refs: [ref(1)], mask: { inputId: "m", refKey: "k1" } })).toBe(true);
    const r = reviewRequest(c);
    expect([r.enhance, r.enhance_only, r.prompt]).toEqual([true, true, "un gatto"]);
    // The written prompt is sent as is, with the user's words, and not rewritten again.
    const written = { ...c, prompt: "A ginger cat asleep on a windowsill.", enhancedFrom: "un gatto" };
    expect(wantsPromptReview(written)).toBe(false);
    const sent = buildRequest(written);
    expect([sent.prompt, sent.enhanced_from, "enhance" in sent, "enhance_only" in sent]).toEqual(["A ginger cat asleep on a windowsill.", "un gatto", false, false]);
    // Emptied box: the user's next words are rewritten again.
    expect("enhanced_from" in buildRequest({ ...written, prompt: " " })).toBe(false);
  });
});

describe("LoRA", () => {
  const l = (id: string, onByDefault = false, available = true) => ({ id, name: id, onByDefault, available, weight: 1 }) as LoraItem;
  const all = [l("film", true), l("angles"), l("gone", true, false), l("a"), l("b")];
  it("a new project uses the ones on by default that are still there", () => {
    expect(activeLoras({ loras: null }, all)).toEqual(["film"]);
    expect(activeLoras({ loras: [] }, all)).toEqual([]);
    expect(activeLoras({ loras: ["angles", "removed", "gone"] }, all)).toEqual(["angles"]);
  });
  it("switches one on or off, at most MAX_LORAS", () => {
    expect(toggleLora({ loras: null }, all, "film")).toEqual([]);
    expect(toggleLora({ loras: null }, all, "angles")).toEqual(["film", "angles"]);
    const full = ["film", "angles", "a"];
    expect(full.length).toBe(MAX_LORAS);
    expect(toggleLora({ loras: full }, all, "b")).toEqual(full);
  });
  it("reusing settings brings back the LoRAs the image was made with", () => {
    const g = { prompt: "x", references: [], mask_input_id: null, outpaint: null, quality: "fast", request: null, loras: [{ id: "film", name: "Film", weight: 0.7 }] } as unknown as GenerationRecord;
    expect(composerFromRecord(g, emptyComposer()).loras).toEqual(["film"]);
    expect(composerFromRecord({ ...g, loras: undefined }, { ...emptyComposer(), loras: ["a"] }).loras).toEqual([]);
  });
});

describe("expansion", () => {
  const zero = { left: 0, right: 0, top: 0, bottom: 0, units: "pixels" as const };
  it("presets", () => {
    expect(expansionPreset("right", 1000, 800, zero)).toMatchObject({ right: 250 });
    const l = expansionPreset("landscape", 1024, 1024, zero);
    expect(l.left + l.right + 1024).toBe(1820);
    const s = expansionPreset("square", 1920, 1080, zero);
    expect(s.top + s.bottom + 1080).toBe(1920);
  });
  it("percent to pixels", () => {
    expect(expansionPixels({ left: 10, right: 0, top: 50, bottom: 0, units: "percent" }, 1000, 600)).toEqual({ left: 100, right: 0, top: 300, bottom: 0 });
  });
});

describe("job labels are truthful", () => {
  const base: JobView = {
    id: "j", status: "running", stage: "generating", step: [12, 30], image: null, seconds_per_step: 2, queue_position: 0, created_at: "",
    started_at: null, finished_at: null, prompt: "", plan: null, seed: 1, results: [], error: null, notes: [], detailed_progress: true,
  };
  it("shows steps and tiles only when reported", () => {
    expect(jobLabel(base)).toBe("Generating · 12/30");
    expect(jobLabel({ ...base, step: null })).toBe("Generating");
    expect(jobLabel({ ...base, status: "queued", queue_position: 3 })).toBe("Queued · 3");
    expect(jobLabel({ ...base, status: "enhancing_prompt", stage: null, step: null })).toBe("Writing the prompt");
    expect(jobLabel({ ...base, stage: "upscaling", step: null })).toBe("Upscaling");
    expect(jobLabel({ ...base, stage: "upscaling", step: [2, 6], image: [1, 2] })).toBe("Upscaling · 2/6 · 1/2");
  });
});

describe("the job's own model (task-050)", () => {
  const models: ExternalModel[] = [
    { label: "Qwen Image 2.1 Turbo", model: "kokon-qwen-turbo", modelName: "qwen-turbo.gguf" },
    { label: "H3 Image", model: "kokon-h3-image", modelName: "h3.gguf" },
  ];
  const job = (o: Partial<JobView>): JobView => ({
    id: "j", status: "queued", stage: null, step: null, image: null, seconds_per_step: null, queue_position: 1, created_at: "",
    started_at: null, finished_at: null, prompt: "", plan: null, seed: null, results: [], error: null, notes: [], detailed_progress: false, ...o,
  });
  it("names the model the job was submitted with, from the picker", () => {
    expect(jobModelLabel(job({ model: "kokon-h3-image" }), models)).toBe("H3 Image");
    expect(jobModelLabel(job({ model: "kokon-qwen-turbo" }), models)).toBe("Qwen Image 2.1 Turbo");
  });
  it("the raw id stands in when the picker no longer knows it; bundled jobs have none", () => {
    expect(jobModelLabel(job({ model: "kokon-gone" }), models)).toBe("kokon-gone");
    expect(jobModelLabel(job({}), models)).toBeNull();
  });
});

describe("one percentage for the whole job", () => {
  // 20 s planned: 15 s to generate, 5 s of upscaler; 8 steps at 1.5 s; the model loads in 10 s.
  const plan = { mode: "generate", estimated_seconds: 20, upscale_share: 0.25, batch_count: 1 } as Plan;
  const job = (o: Partial<JobView>): JobView => ({
    id: "j", status: "running", stage: null, step: null, image: null, seconds_per_step: null, queue_position: 0, created_at: "",
    started_at: null, finished_at: null, prompt: "", plan, seed: 1, results: [], error: null, notes: [], detailed_progress: true, ...o,
  });
  const clock = (o: Partial<JobClock>): JobClock => ({ elapsed: 0, inPhase: 0, inRunning: 0, sinceStep: 0, enhance: false, loadSeconds: 10, enhancerSecondsPerWord: 0.015, ...o });

  it("counts every phase still to come", () => {
    // Loading: the rest of the load, then generation, upscaler and saving.
    expect(jobSecondsLeft(job({ status: "starting_backend" }), clock({ inPhase: 4 }))).toBeCloseTo(6 + 15 + 5 + 1);
    // With the enhancer on, its time too.
    expect(jobSecondsLeft(job({ status: "preparing" }), clock({ enhance: true }))).toBeCloseTo(0.5 + (0.5 + 110 * 0.015) + 21);
    // Sampling: the steps left at the measured pace, decoding, upscaler, saving.
    expect(jobSecondsLeft(job({ stage: "generating", step: [4, 8], seconds_per_step: 1.5 }), clock({}))).toBeCloseTo(4 * 1.5 + 1.5 + 5 + 1);
    // Upscaling: the tiles left at the measured pace, then saving.
    expect(jobSecondsLeft(job({ stage: "upscaling", step: [1, 3], seconds_per_step: 1.5 }), clock({}))).toBeCloseTo(2 * 1.5 + 1);
    // The enhancer's own pace once it writes: 20 words in 1 s, ~110 asked.
    const writing = job({ status: "enhancing_prompt", enhanced_prompt: Array(20).fill("word").join(" ") });
    expect(jobSecondsLeft(writing, clock({ inPhase: 1, enhance: true }))).toBeCloseTo(90 / 20 + 21);
  });

  it("moves with time, forms the logo only after the upscaler, and reaches 100 only when done", () => {
    // Accurate estimates: the percentage is the share of the time spent.
    const loading = jobPercent(job({ status: "starting_backend" }), clock({ elapsed: 5, inPhase: 5 }));
    expect(loading).toBeCloseTo((100 * 5) / 31, 0);
    const halfSteps = jobPercent(job({ stage: "generating", step: [4, 8], seconds_per_step: 1.5 }), clock({ elapsed: 10 + 7, inRunning: 7 }));
    expect(halfSteps).toBeGreaterThan(loading);
    // Generation done, upscaler not started: well short of the logo (92 %).
    const decoded = jobPercent(job({ stage: "upscaling", step: [0, 3] }), clock({ elapsed: 25 }));
    expect(decoded).toBeLessThan(85);
    const lastTile = jobPercent(job({ stage: "upscaling", step: [3, 3], seconds_per_step: 1.6 }), clock({ elapsed: 30 }));
    expect(lastTile).toBeGreaterThan(92);
    expect(jobPercent(job({ status: "saving" }), clock({ elapsed: 31, inPhase: 9 }))).toBeLessThanOrEqual(99);
    expect(jobPercent(job({ status: "done" }), clock({ elapsed: 31 }))).toBe(100);
    expect(jobPercent(job({ status: "queued" }), clock({}))).toBe(0);
  });

  it("an overrun slows the bar instead of stopping it", () => {
    const a = jobPercent(job({ status: "starting_backend" }), clock({ elapsed: 30, inPhase: 30 }));
    const b = jobPercent(job({ status: "starting_backend" }), clock({ elapsed: 60, inPhase: 60 }));
    expect(b).toBeGreaterThan(a);
    expect(b).toBeLessThan(99);
  });

  it("an upscale is all upscaler, and an unmeasured machine still gets a curve", () => {
    const quick = { mode: "upscale", estimated_seconds: 8, upscale_share: 0.8, batch_count: 1 } as Plan;
    expect(jobSecondsLeft(job({ plan: quick, stage: "upscaling", step: [0, 4] }), clock({}))).toBeCloseTo(8 + 1);
    const unknown = { ...plan, estimated_seconds: 0 };
    expect(jobPercent(job({ plan: unknown, stage: "encoding_prompt" }), clock({ elapsed: 3, inRunning: 3 }))).toBeGreaterThan(0);
  });

  it("shows the time left only once the engine's pace is known", () => {
    expect(remainingSeconds(job({ stage: "generating", step: [4, 8], seconds_per_step: 1.5 }), clock({}))).toBeCloseTo(4 * 1.5 + 1.5 + 5 + 1);
    expect(remainingSeconds(job({ stage: "generating", step: [0, 8] }), clock({}))).toBeNull();
    expect(remainingSeconds(job({ status: "starting_backend" }), clock({}))).toBeNull();
  });
});

describe("upscaling", () => {
  it("presets are real enlargements within limits", () => {
    const t = upscaleTargets(1376, 768);
    expect(t.map((x) => x.key)).toEqual(["2x", "4k"]);
    expect(t[0]).toMatchObject({ width: 2752, height: 1536 });
    expect(t[1]).toMatchObject({ width: 3840, height: 2143 });
    // Portrait 4K uses the long side.
    expect(upscaleTargets(768, 1376).find((x) => x.key === "4k")).toMatchObject({ width: 2143, height: 3840 });
    // A 1 MP edit of a 5120x2880 photo can go back to the photo's size.
    expect(upscaleTargets(1376, 768, { width: 5120, height: 2880 }).map((x) => x.key)).toEqual(["2x", "4k", "source"]);
    expect(upscaleTargets(5120, 2880, { width: 5120, height: 2880 }).map((x) => x.key), "2x is over 40 MP; 4K and source are not larger").toEqual([]);
    expect(upscaleTargets(4000, 4000).length).toBe(0);
  });
  it("custom width keeps the aspect", () => {
    expect(sizeForWidth(1376, 768, 3000)).toEqual({ width: 3000, height: 1674 });
  });
  it("builds an upscale request without a prompt", () => {
    const r = upscaleRequest("gen:abc", { width: 2752, height: 1536 }, "abc");
    expect(r).toMatchObject({ mode: "upscale", images: ["gen:abc"], prompt: "", parent_id: "abc", upscale: { method: "quick", width: 2752, height: 1536 } });
  });
  it("summarises the pipeline for the details panel", () => {
    const g = {
      width: 2752, height: 1536, working_width: 2048, working_height: 1152,
      pipeline: {
        base: { width: 1376, height: 768 }, refine: "fast", refine_steps: 6, refine_denoise: 0.35, hires_upscaler: "4x-UltraSharp",
        cache_threshold: 0.2, enlarged_with: "4x-UltraSharp", enlarged_from: { width: 2048, height: 1152 },
      },
    } as unknown as GenerationRecord;
    expect(pipelineSummary(g)).toBe("1376×768 → refined 2048×1152 (Fast, 6 steps, UltraSharp) → 2752×1536 (UltraSharp)");
    const edit = { ...g, width: 5120, height: 2880, pipeline: { ...g.pipeline!, base: null, enlarged_from: { width: 1376, height: 768 }, enlarged_with: "Lanczos" } } as GenerationRecord;
    expect(pipelineSummary(edit)).toBe("1376×768 → 5120×2880 (Lanczos)");
    expect(pipelineSummary({ ...g, pipeline: null } as GenerationRecord)).toBeNull();
  });
  it("describes plans", () => {
    const p = {
      output: { width: 2752, height: 1536 }, working: { width: 2080, height: 1152 }, content: { x: 12, y: 2, width: 2056, height: 1148 },
      upscaler: "4xNomos2_hq_mosr", upscale: null,
    } as unknown as Plan;
    expect(planPipeline(p)).toBe("2080×1152 render → 2752×1536 output (MoSR)");
    const quick = { ...p, upscaler: null, upscale: { method: "quick", source: { width: 1376, height: 768 } } } as Plan;
    expect(planPipeline(quick)).toBe("1376×768 → 2752×1536 (Lanczos)");
  });
  it("the Upscale sheet's first line names what will actually run (task-051)", () => {
    const mosr = { model: "4xNomos2_hq_mosr", available: true as const, external: true };
    // External engine: the service's runnability decision decides, even though the
    // one-shot flag is gone from every current build (the 11-29 sheet read "Lanczos"
    // for this exact state).
    expect(upscaleVia(mosr, false)).toBe("MoSR");
    expect(upscaleVia({ model: "4x_NMKD-Superscale-SP_178000_G", available: true, external: true }, false)).toBe("Superscale-SP");
    expect(upscaleVia({ model: "4xNomos2_hq_mosr", available: false, external: true }, false)).toBe("Lanczos");
    expect(upscaleVia({ model: "4xNomos2_hq_mosr", available: null, external: true }, false)).toBe("the engine's upscaler (Lanczos until it answers)");
    expect(upscaleVia(undefined, null)).toBe("Lanczos");
    // Bundled engine: the dead one-shot flag still reads as "cannot run".
    expect(upscaleVia({ model: "4xNomos2_hq_mosr", available: true }, false)).toBe("Lanczos");
    expect(upscaleVia({ model: "4xNomos2_hq_mosr", available: true }, true)).toBe("MoSR");
    expect(upscaleVia({ model: "4xNomos2_hq_mosr", available: true }, undefined)).toBe("MoSR");
  });
});

describe("before / after comparison", () => {
  const rec = (mode: string, extra: Partial<GenerationRecord> = {}) =>
    ({ mode, references: [{ index: 0, input_id: "in1", width: 1000, height: 500 }], outpaint: null, ...extra }) as unknown as GenerationRecord;

  it("edits, inpaints, upscales and LUT results compare against the whole source", () => {
    for (const m of ["edit", "inpaint", "upscale", "lut"]) expect(compareBase(rec(m))).toEqual({ inputId: "in1", rect: { x: 0, y: 0, w: 1, h: 1 } });
  });

  it("an expanded image places the source inside the larger result", () => {
    const b = compareBase(rec("outpaint", { outpaint: { left: 500, right: 500, top: 0, bottom: 500 } }))!;
    expect(b.rect).toEqual({ x: 0.25, y: 0, w: 0.5, h: 0.5 });
  });

  it("a LUT result says which LUT and how strong", () => {
    const lut = { name: "Warm Film", title: null, intensity: 0.8 };
    expect(lutInfo(rec("lut", { request: { mode: "lut", images: ["gen:a"], lut } as unknown as GenerationRecord["request"] }))).toEqual(lut);
    expect(lutInfo(rec("edit", { request: null }))).toBeNull();
  });

  it("new images and multi-reference results have no before", () => {
    expect(compareBase(rec("generate"))).toBeNull();
    expect(compareBase(rec("multi_reference"))).toBeNull();
    expect(compareBase(rec("edit", { references: [] }))).toBeNull();
  });

  it("marks only pixels that changed beyond the threshold, and uncovered pixels", () => {
    const after = new Uint8ClampedArray([100, 100, 100, 255, 100, 100, 100, 255, 200, 0, 0, 255, 50, 50, 50, 255]);
    const before = new Uint8ClampedArray([100, 100, 100, 255, 110, 100, 100, 255, 0, 0, 0, 255, 0, 0, 0, 0]);
    const out = new Uint8ClampedArray(16);
    expect(diffPixels(after, before, out)).toBe(0.5);
    expect(out[0]).toBe(out[1]); // unchanged: grey
    expect(out[4]).toBe(out[5]); // small change below the threshold: grey
    expect(out[8]).toBeGreaterThan(out[9]); // big change: red
    expect(out[12]).toBeGreaterThan(out[13]); // not covered by the source (expanded): red
  });
});

describe("project versions", () => {
  it("numbers each new image, and the images made from it within it", () => {
    // import, edit, edit; new image, its edit; new seed of the new image; edit of the first
    // import again; combine led by the second image; a pending edit of 1.1.
    const items = [
      { key: "a", source: "input:a", from: [] },
      { key: "b", source: "gen:b", from: ["input:a"] },
      { key: "c", source: "gen:c", from: ["gen:b"] },
      { key: "d", source: "gen:d", from: [] },
      { key: "e", source: "gen:e", from: ["gen:d"] },
      { key: "f", source: "gen:f", from: ["gen:d"], variant: true },
      { key: "g", source: "gen:g", from: ["input:a"] },
      { key: "h", source: "gen:h", from: ["gen:d", "gen:c"] },
      { key: "i", source: null, from: ["gen:b"] },
    ];
    expect(versionLabels(items)).toEqual({ a: "1", b: "1.1", c: "1.2", d: "2", e: "2.1", f: "3", g: "1.3", h: "2.2", i: "1.4" });
  });

  it("formats project age", () => {
    const now = 1_000_000_000_000;
    expect(timeAgo(now - 5_000, now)).toBe("just now");
    expect(timeAgo(now - 5 * 60_000, now)).toBe("5m ago");
    expect(timeAgo(now - 3 * 3_600_000, now)).toBe("3h ago");
    expect(timeAgo(now - 2 * 86_400_000, now)).toBe("2d ago");
  });
});

describe("setup wizard", () => {
  const item = (p: Partial<InstallItem>): InstallItem => ({
    id: "x", label: "X", kind: "model", size: 4_199_565_024, received: 0, state: "pending", error: null, hint: null, url: "", page: "", path: "", ...p,
  });
  it("formats sizes like download pages", () => {
    expect(formatBytes(4_199_565_024)).toBe("4.2 GB");
    expect(formatBytes(14_230_275_808)).toBe("14 GB");
    expect(formatBytes(66_961_958)).toBe("67 MB");
    expect(formatBytes(512)).toBe("1 KB");
  });
  it("counts progress only over files still to install", () => {
    const p = installProgress([item({ state: "present", received: 100, size: 100 }), item({ size: 200, received: 50, state: "downloading" })]);
    expect(p).toEqual({ received: 50, total: 200, frac: 0.25 });
    expect(installProgress([item({ state: "present" })]).frac).toBe(1);
  });
});

describe("undo between versions", () => {
  const items = [
    { key: "orig", source: "input:a", from: null },
    { key: "v1", source: "gen:1", from: "input:a" },
    { key: "v2", source: "gen:2", from: "gen:1" },
    { key: "v3", source: "gen:3", from: "input:a" }, // a second edit of the original
    { key: "t2i", source: "gen:4", from: null },
  ];
  it("goes back to the image a version was made from", () => {
    expect(undoTarget(items, "v2")).toBe("v1");
    expect(undoTarget(items, "v3")).toBe("orig");
  });
  it("falls back to the previous version, and stops at the first", () => {
    expect(undoTarget(items, "t2i")).toBe("v3");
    expect(undoTarget(items, "orig")).toBeNull();
    expect(undoTarget(items, "missing")).toBeNull();
  });
});

describe("timeline links", () => {
  // Original -> v1 (edit) -> v2 (edit); v3 new image; v4 edits v3; v5 edits v1 again;
  // v6 combines v2 and v4; v7 is a new seed of v3; v8 comes from a file outside the project.
  const items = [
    { key: "orig", source: "input:a", from: [] },
    { key: "v1", source: "gen:1", from: ["input:a"] },
    { key: "v2", source: "gen:2", from: ["gen:1"] },
    { key: "v3", source: "gen:3", from: [] },
    { key: "v4", source: "gen:4", from: ["gen:3"] },
    { key: "v5", source: "gen:5", from: ["gen:1"] },
    { key: "v6", source: null, from: ["gen:2", "gen:4"] },
    { key: "v7", source: "gen:7", from: ["gen:3"], variant: true },
    { key: "v8", source: "gen:8", from: ["C:\elsewhere.png"] },
  ];
  const l = timelineLinks(items);
  it("continues a line, and breaks it for a new image", () => {
    expect(l.orig).toEqual({ kind: "start", parents: [] });
    expect(l.v1).toEqual({ kind: "next", parents: ["orig"] });
    expect(l.v2.kind).toBe("next");
    expect(l.v3.kind).toBe("start");
    expect(l.v4).toEqual({ kind: "next", parents: ["v3"] });
  });
  it("joins versions made from earlier or several versions", () => {
    expect(l.v5).toEqual({ kind: "branch", parents: ["v1"] });
    expect(l.v6).toEqual({ kind: "combine", parents: ["v2", "v4"] });
    expect(l.v7).toEqual({ kind: "branch", parents: ["v3"] });
    expect(l.v8.kind).toBe("start");
  });
  it("marks a new seed of the version just before", () => {
    const v = timelineLinks([
      { key: "a", source: "gen:1", from: [] },
      { key: "b", source: "gen:2", from: ["gen:1"], variant: true },
    ]);
    expect(v.b).toEqual({ kind: "variant", parents: ["a"] });
  });
});

describe("aspect ratios", () => {
  it("parses ratios within the service's 1:8 to 8:1 range", () => {
    expect(parseRatio("16:9")).toBeCloseTo(16 / 9);
    expect(parseRatio("2.35 : 1")).toBeCloseTo(2.35);
    expect(parseRatio("1920x1080")).toBeCloseTo(16 / 9);
    expect(parseRatio("10:1")).toBeNull();
    expect(parseRatio("wide")).toBeNull();
  });
  it("names sizes by their ratio", () => {
    expect(aspectLabel(1920, 1080)).toBe("16:9");
    expect(aspectLabel(2752, 1536)).toBe("16:9");
    expect(aspectLabel(1400, 1000)).toBe("7:5");
    expect(aspectLabel(1850, 1000)).toBe("1.85:1");
    expect(aspectLabel(1000, 1850)).toBe("1:1.85");
  });
  it("keeps the pixel count when the ratio changes", () => {
    const s = sizeForRatio(16 / 9, 1024 * 1024);
    expect(s.width % 16 + (s.height % 16)).toBe(0);
    expect(Math.abs((s.width * s.height) / (1024 * 1024) - 1)).toBeLessThan(0.03);
    expect(aspectLabel(s.width, s.height)).toBe("16:9");
  });
  it("sizes a screen preset by its long side, in either orientation", () => {
    expect(sizeForLongSide(16 / 9, 3840)).toEqual({ width: 3840, height: 2160 });
    expect(sizeForLongSide(9 / 16, 1920)).toEqual({ width: 1080, height: 1920 });
    expect(sizeForLongSide(1760 / 2368, 3840)).toEqual({ width: 2854, height: 3840 });
  });
  it("expands to a ratio or an exact size without cropping", () => {
    expect(expandToRatio(1000, 1000, 2)).toEqual({ left: 500, right: 500, top: 0, bottom: 0, units: "pixels" });
    expect(expandToRatio(2000, 1000, 1)).toEqual({ left: 0, right: 0, top: 500, bottom: 500, units: "pixels" });
    expect(expandToSize(1000, 800, 1501, 700)).toEqual({ left: 250, right: 251, top: 0, bottom: 0, units: "pixels" });
  });
});

describe("timeline arcs", () => {
  it("puts an arc above every shorter arc it overlaps", () => {
    // 1->3 and 3->5 only touch at 3 (overlap), 0->6 spans both, 7->8 is apart.
    const p = arcLayout([{ a: 1, b: 3 }, { a: 3, b: 5 }, { a: 0, b: 6 }, { a: 7, b: 8 }]);
    expect(p[0].lane).toBe(0);
    expect(p[1].lane).toBe(1);
    expect(p[2].lane).toBe(2);
    expect(p[3].lane).toBe(0);
  });
  it("spreads ends that meet at one item, keeping the order of the other ends", () => {
    // Both arcs end at 6 (a combine of 2 and 4); the one from further left ends further left.
    const p = arcLayout([{ a: 4, b: 6 }, { a: 2, b: 6 }]);
    expect(p[1].dx2).toBeLessThan(p[0].dx2);
    expect(p[0].dx2 + p[1].dx2).toBe(0);
    expect(p[0].dx1).toBe(0);
  });
});

describe("gallery preview", () => {
  it("stays on the same image when the list shifts", () => {
    // A new image arrives at the top: the shown image moves down one place.
    expect(previewIndex(["a", "b", "c"], "b", 1)).toBe(1);
    expect(previewIndex(["new", "a", "b", "c"], "b", 1)).toBe(2);
  });
  it("falls back to the last position when the image is gone", () => {
    expect(previewIndex(["a", "c"], "b", 1)).toBe(1);
    expect(previewIndex(["a"], "b", 4)).toBe(0);
    expect(previewIndex([], "b", 0)).toBeNull();
  });
  it("moves to a neighbour on removal", () => {
    expect(neighbourAfterRemoval(["a", "b", "c"], "b")).toBe("c");
    expect(neighbourAfterRemoval(["a", "b", "c"], "c")).toBe("b");
    expect(neighbourAfterRemoval(["a"], "a")).toBeNull();
    expect(neighbourAfterRemoval(["a"], "x")).toBeNull();
  });
});

describe("formatDuration", () => {
  it("rounds to whole seconds before splitting minutes", () => {
    expect(formatDuration(0.2)).toBe("1s");
    expect(formatDuration(59.4)).toBe("59s");
    expect(formatDuration(59.6)).toBe("1m");
    expect(formatDuration(119.6)).toBe("2m");
    expect(formatDuration(125)).toBe("2m 5s");
    expect(formatDuration(3900)).toBe("65m");
  });
});

describe("star prompt", () => {
  it("waits for enough images and a free screen", () => {
    expect(starPromptDue(STAR_PROMPT_AFTER - 1, false)).toBe(false);
    expect(starPromptDue(STAR_PROMPT_AFTER, true)).toBe(false);
    expect(starPromptDue(STAR_PROMPT_AFTER, false)).toBe(true);
    expect(starPromptDue(STAR_PROMPT_AFTER + 3, false)).toBe(true);
  });
});

describe("page version", () => {
  it("reloads once when the service runs another version", () => {
    expect(pageOutdated("0.11.0", "0.11.0", null)).toBe(false);
    expect(pageOutdated("0.11.0", "0.11.1", null)).toBe(true);
    expect(pageOutdated("0.11.0", "0.11.1", "0.11.1")).toBe(false);
    // a later update gets its own reload
    expect(pageOutdated("0.11.1", "0.11.2", "0.11.1")).toBe(true);
    expect(pageOutdated("0.11.0", undefined, null)).toBe(false);
    expect(pageOutdated("", "0.11.0", null)).toBe(false);
  });
});

describe("full screen in a browser", () => {
  it("keeps the preview until the zoom needs the full image", () => {
    const square = { width: 4096, height: 4096 };
    // Fitted to an iPhone (390 px wide, 3x): 1170 device px, the preview is enough.
    expect(viewerWantsFull(square, 390 / 4096, 3)).toBe(false);
    // Pinched in a little past it, or at 100 %.
    expect(viewerWantsFull(square, 0.11, 3)).toBe(true);
    expect(viewerWantsFull(square, 1, 3)).toBe(true);
    // A portrait image fitted by its height already needs more than the preview.
    expect(viewerWantsFull({ width: 1536, height: 2048 }, 520 / 2048, 3)).toBe(true);
    // Size not known yet.
    expect(viewerWantsFull({ width: 0, height: 0 }, 1, 3)).toBe(false);
  });
});

describe("opening a project in a browser", () => {
  it("shows the preview only where it is as sharp as the full image", () => {
    expect(PREVIEW_SIDE).toBe(1280);
    // iPhone (390 px wide, 3x): a square image fills the width, 1170 device px.
    expect(stageFitsPreview(390, 390, 3)).toBe(true);
    // A portrait image there is drawn taller than the preview.
    expect(stageFitsPreview(366, 488, 3)).toBe(false);
    // A desktop browser: fits at 1x, not on a 2x screen.
    expect(stageFitsPreview(1000, 750, 1)).toBe(true);
    expect(stageFitsPreview(1000, 750, 2)).toBe(false);
    expect(stageFitsPreview(1280, 1280, 1)).toBe(true);
    expect(stageFitsPreview(1281, 600, 1)).toBe(false);
    // Not measured yet, or an odd devicePixelRatio.
    expect(stageFitsPreview(0, 0, 3)).toBe(false);
    expect(stageFitsPreview(600, 600, 0)).toBe(true);
  });

  it("drops only the versions the service knew and has no record for", () => {
    const items = [
      { key: "i", kind: "input", inputId: "in1" },
      { key: "a", kind: "gen", genId: "g1" },
      { key: "gone", kind: "gen", genId: "g2" },
      { key: "new", kind: "gen", genId: "g3" },
      { key: "j", kind: "job" },
    ];
    const records = { generations: { g1: {} }, inputs: { in1: {} } };
    expect([...goneVersions(items, records, ["i", "a", "gone", "j"])]).toEqual(["gone"]);
    // A deleted input is dropped too; with no copy known, nothing is dropped.
    expect([...goneVersions(items, { generations: { g1: {}, g2: {}, g3: {} }, inputs: {} }, ["i"])]).toEqual(["i"]);
    expect(goneVersions(items, { generations: {}, inputs: {} }, []).size).toBe(0);
  });
});



describe("whatsNewDue", () => {
  it("once per release after an update, never on a new install", () => {
    expect(whatsNewDue({ welcomeSeen: true, whatsNewSeen: "0.11.0" }, "0.11.1")).toBe(true);
    expect(whatsNewDue({ welcomeSeen: true, whatsNewSeen: "0.11.1" }, "0.11.1")).toBe(false);
    expect(whatsNewDue({}, "0.11.1")).toBe(false);
  });
});

describe("project list", () => {
  it("projectTitle drops an image file's extension only", () => {
    expect(projectTitle("4.png")).toBe("4");
    expect(projectTitle("Kitchen.JPG")).toBe("Kitchen");
    expect(projectTitle("make it night.")).toBe("make it night.");
  });
  it("isGenericName: names that say nothing about the picture", () => {
    for (const n of ["image", "image.png", "4.png", "IMG_1234.JPG", "Screenshot 2026-10-01 at 10.00.00.png", "WhatsApp Image 2026-10-01 at 10.00.00.jpeg", "image (3).png", "PXL_20261001_101010.jpg", "Imported image"]) expect(isGenericName(n), n).toBe(true);
    for (const n of ["Kitchen Scene", "photo of my dog", "grandma.jpg", "Halloween Project", "imagery"]) expect(isGenericName(n), n).toBe(false);
  });
  it("dayGroup: by calendar day", () => {
    const now = new Date(2026, 10, 4, 10).getTime();
    expect(dayGroup(new Date(2026, 10, 4, 1).getTime(), now)).toBe("Today");
    expect(dayGroup(new Date(2026, 10, 3, 23).getTime(), now)).toBe("Yesterday");
    expect(dayGroup(new Date(2026, 9, 30).getTime(), now)).toBe("Previous 7 days");
    expect(dayGroup(new Date(2026, 9, 10).getTime(), now)).toBe("Previous 30 days");
    expect(dayGroup(new Date(2026, 0, 1).getTime(), now)).toBe("Older");
  });
});

describe("expand: placing the image", () => {
  it("moves the extra space between sides, keeps the size, snaps to 8 px and to the edges", () => {
    const centred = { left: 100, right: 100, top: 50, bottom: 50 };
    expect(placeInCanvas(centred, 0, 50)).toEqual({ left: 0, right: 200, top: 48, bottom: 52, units: "pixels" });
    expect(placeInCanvas(centred, 197, 103)).toEqual({ left: 200, right: 0, top: 100, bottom: 0, units: "pixels" });
    expect(placeInCanvas(centred, -40, 999)).toEqual({ left: 0, right: 200, top: 100, bottom: 0, units: "pixels" });
    expect(placeInCanvas({ left: 0, right: 0, top: 30, bottom: 30 }, 20, 0).left).toBe(0);
  });
});

describe("Layers lab status lines", () => {
  it("names the object and the cut-out's step", () => {
    expect(cutoutText("Vase", "model", 0, 42)).toBe("Vase · getting the sticker model (once, 224 MB) · 42%");
    expect(cutoutText("Vase", "model", 0, null)).toBe("Vase · getting the sticker model (once, 224 MB)");
    expect(cutoutText("Vase", "sending", 3, null)).toBe("Vase · sending to the model");
    expect(cutoutText("Vase", "matting", 0.4, null)).toBe("Vase · model at work");
    expect(cutoutText("Vase", "matting", 6.7, null)).toBe("Vase · model at work · 6 s");
    expect(cutoutText("Vase", "edges", 9, null)).toBe("Vase · refining the edge");
  });
  it("shows a job's step only while it runs and the engine has said how many", () => {
    expect(jobStepText({ status: "running", step: [3, 8] })).toBe("step 3 of 8");
    expect(jobStepText({ status: "running", step: [9, 8] })).toBe("step 8 of 8");
    expect(jobStepText({ status: "running", step: [0, 0] })).toBe("");
    expect(jobStepText({ status: "queued", step: null })).toBe("");
  });
  it("cancels a download only when it is the lab's own", () => {
    expect(downloadIsFor({ running: true, preset: "matting" }, "matting")).toBe(true);
    expect(downloadIsFor({ running: true, preset: "segment" }, "matting")).toBe(false);
    expect(downloadIsFor({ running: false, preset: "matting" }, "matting")).toBe(false);
    expect(downloadIsFor(null, "segment")).toBe(false);
  });
});

describe("more like this", () => {
  const g = {
    id: "g1", mode: "generate", prompt: "A tabby cat on a sunlit windowsill, soft light.", original_prompt: "un gatto",
    request: { prompt: "un gatto", mode: "auto", images: [], quality: "quality", seed: 42, enhance: true, aspect_ratio: "16:9", width: 1600, height: 900 },
  } as unknown as GenerationRecord;
  it("starts from the image with the prompt it was made with", () => {
    const r = moreLikeThisRequest(g)!;
    expect(r).toMatchObject({ mode: "generate", images: ["gen:g1"], vary: MORE_LIKE_THIS.subtle, seed: null, enhance: false, quality: "quality", parent_id: "g1" });
    expect(r.prompt).toBe(g.prompt);
    expect(r.enhanced_from).toBe("un gatto");
    expect(moreLikeThisRequest(g, MORE_LIKE_THIS.strong)!.vary).toBe(0.7);
    expect([r.aspect_ratio, r.width, r.height]).toEqual([undefined, undefined, undefined]);
  });
  it("is for text-to-image results only", () => {
    expect(moreLikeThisRequest({ ...g, mode: "edit" } as GenerationRecord)).toBeNull();
    expect(moreLikeThisRequest({ ...g, request: null } as unknown as GenerationRecord)).toBeNull();
  });
});

describe("modelRequest", () => {
  const external = { gateway: "http://127.0.0.1:8080/engine", model: "a", modelName: "a.gguf", sample: { steps: 8 } };
  const model = { label: "Fast", model: "a", modelName: "a.gguf", sample: { steps: 8, cfg: 1.0 } };
  it("keeps the configured gateway, takes the model details from the entry", () => {
    const r = modelRequest(external, model);
    expect(r.gateway).toBe("http://127.0.0.1:8080/engine");
    expect(r.model).toBe("a");
    expect(r.modelName).toBe("a.gguf");
    expect(r.sample).toEqual({ steps: 8, cfg: 1.0 });
  });
  it("an entry without overrides sends none", () => {
    const r = modelRequest(external, { label: "X", model: "b", modelName: "b.gguf" });
    expect(r.sample).toBeUndefined();
    expect(r.vlm).toBeUndefined();
    expect(r.promptBundle).toBeUndefined();
  });
  it("a per-pipeline gateway override wins over the service-wide one", () => {
    const r = modelRequest(external, { label: "K", model: "k", modelName: "k.gguf", gateway: "http://10.0.0.2:8081" });
    expect(r.gateway).toBe("http://10.0.0.2:8081");
  });
  it("the VLM sub-entry and prompt bundle ride along on the switch", () => {
    const vlm = { entrypoint: "http://127.0.0.1:8081/upstream/kokon-pup-flux-image-3-klein", model: "pup", apiKey: "k1" };
    const r = modelRequest(external, { label: "K", model: "k", modelName: "k.gguf", vlm, promptBundle: "bfl-klein" });
    expect(r.vlm).toEqual(vlm);
    expect(r.promptBundle).toBe("bfl-klein");
  });
  it("a door tile pin rides along on the switch (task-044: the H3 VAE meshes above 256 px)", () => {
    const r = modelRequest(external, { label: "H", model: "h", modelName: "h.gguf", vaeTileSize: 256 });
    expect(r.vaeTileSize).toBe(256);
    const r2 = modelRequest(external, { label: "X", model: "b", modelName: "b.gguf" });
    expect(r2.vaeTileSize).toBeUndefined();
  });
});

describe("entryForModel", () => {
  const models = [
    { label: "Turbo", model: "a", modelName: "m-turbo.gguf" },
    { label: "Full", model: "b", modelName: "m-full.gguf" },
  ];
  it("matches on the full recorded name", () => expect(entryForModel(models, "m-turbo.gguf")?.label).toBe("Turbo"));
  it("matches on the stem when one side drops the extension", () => expect(entryForModel(models, "m-full")?.label).toBe("Full"));
  it("is null for no match, or an empty name", () => {
    expect(entryForModel(models, "other.gguf")).toBeNull();
    expect(entryForModel(models, "")).toBeNull();
    expect(entryForModel(models, null)).toBeNull();
  });
  it("is null when there are no models", () => expect(entryForModel([], "m-turbo.gguf")).toBeNull());
});

describe("entryForGeneration", () => {
  // The box's two Q8 tenants share the engine-reported name; the tenant id decides.
  const models = [
    { label: "Turbo", model: "kokon-turbo", modelName: "m-turbo.gguf" },
    { label: "Full", model: "kokon-full", modelName: "model-Q8_0.gguf" },
    { label: "Klein", model: "kokon-klein", modelName: "model-Q8_0.gguf" },
  ];

  it("prefers the tenant id over the ambiguous reported name", () => {
    expect(entryForGeneration(models, { external_model: "kokon-klein", model: "model-Q8_0.gguf" })?.label).toBe("Klein");
    expect(entryForGeneration(models, { external_model: "kokon-full", model: "model-Q8_0.gguf" })?.label).toBe("Full");
  });

  it("falls back to the reported name when the record carries no tenant or it is not in the picker", () => {
    expect(entryForGeneration(models, { model: "m-turbo.gguf" })?.label).toBe("Turbo");
    expect(entryForGeneration(models, { external_model: "gone", model: "model-Q8_0.gguf" })?.label).toBe("Full");
    expect(entryForGeneration(models, null)).toBeNull();
    expect(entryForGeneration(models, {})).toBeNull();
  });

  it("lets a known tenant win over a different reported name", () => {
    expect(entryForGeneration(models, { external_model: "kokon-full", model: "m-turbo.gguf" })?.label).toBe("Full");
  });
});

describe("entry capability flags (task-042)", () => {
  // H3 takes no mask (its editing is text + reference images) and offers its own
  // resolution list with the native 4096² tier; the others keep the class defaults.
  const models: ExternalModel[] = [
    { label: "H3", model: "kokon-h3", modelName: "m-h3.gguf", resolutions: ["auto", "1k", "2k", "4k"], supportsInpaint: false },
    { label: "Turbo", model: "kokon-turbo", modelName: "m-turbo.gguf" },
    { label: "Klein", model: "kokon-klein", modelName: "model-Q8_0.gguf" },
  ];

  it("resolutions: the entry's list when it has one, else the standard list", () => {
    expect(resolutionOptions(models, "kokon-h3")).toEqual(["auto", "1k", "2k", "4k"]);
    expect(resolutionOptions(models, "kokon-turbo")).toEqual(["auto", "1k", "1.5k", "2k", "source"]);
    expect(resolutionOptions(models, undefined)).toEqual(["auto", "1k", "1.5k", "2k", "source"]);
  });

  it("supportsInpaint: the entry's flag beats the class rule", () => {
    expect(entrySupportsInpaint(models, "kokon-h3")).toBe(false);
    // class rule: klein has no inpaint pass, everything else does
    expect(entrySupportsInpaint(models, "kokon-klein")).toBe(false);
    expect(entrySupportsInpaint(models, "kokon-turbo")).toBe(true);
    expect(entrySupportsInpaint(models, undefined)).toBe(true);
    // an explicit true also stands (a box model with an inpaint pass)
    expect(entrySupportsInpaint([{ ...models[2], supportsInpaint: true } as ExternalModel], "kokon-klein")).toBe(true);
  });
});

describe("maxRefs", () => {
  const profile = (id: string, max?: unknown) => ({
    id,
    recommendedSettings: max === undefined ? {} : { max_references: max },
  });
  it("defaults to 10 when the config is absent or carries no value", () => {
    expect(maxRefs(null)).toBe(10);
    expect(maxRefs({})).toBe(10);
    expect(maxRefs({ activeProfile: "a", profiles: [profile("a")] })).toBe(10);
  });
  it("reads the active profile's value", () => {
    const cfg = { activeProfile: "b", profiles: [profile("a", 4), profile("b", 7)] };
    expect(maxRefs(cfg)).toBe(7);
    expect(maxRefs({ ...cfg, activeProfile: "a" })).toBe(4);
    // A profile the picker does not know falls back to the first one.
    expect(maxRefs({ ...cfg, activeProfile: "gone" })).toBe(4);
  });
  it("a missing or broken value falls back to the default", () => {
    expect(maxRefs({ profiles: [profile("a", 0)] })).toBe(10);
    expect(maxRefs({ profiles: [profile("a", -3)] })).toBe(10);
    expect(maxRefs({ profiles: [profile("a", "10")] })).toBe(10); // not an integer in the wire shape
    expect(maxRefs({ profiles: [profile("a", 3.5)] })).toBe(10);
  });
});

describe("layout boxes", () => {
  const rect = { x1: 0.1, y1: 0.2, x2: 0.3, y2: 0.4 };

  it("a body drag moves the whole rect (the far corners travel too)", () => {
    // The pre-fix drag wrote only the new top-left: the rect collapsed toward the drag.
    const m = movedBox(rect, 0.15, 0.1);
    expect(m.x1).toBeCloseTo(0.25);
    expect(m.y1).toBeCloseTo(0.3);
    expect(m.x2).toBeCloseTo(0.45);
    expect(m.y2).toBeCloseTo(0.5);
    expect(m.x2 - m.x1).toBeCloseTo(rect.x2 - rect.x1);
    expect(m.y2 - m.y1).toBeCloseTo(rect.y2 - rect.y1);
  });

  it("a body drag clamps at the canvas edges without stretching", () => {
    const big = { x1: 0.8, y1: 0.8, x2: 0.99, y2: 0.99 };
    const m = movedBox(big, 0.5, -2);
    expect(m.x1).toBeCloseTo(0.81);
    expect(m.y1).toBeCloseTo(0);
    expect(m.x2).toBeCloseTo(1);
    expect(m.y2).toBeCloseTo(0.19);
    const up = movedBox(rect, -5, 0.5);
    expect(up.x1).toBeCloseTo(0);
    expect(up.y1).toBeCloseTo(0.7);
    expect(up.x2).toBeCloseTo(0.2);
    expect(up.y2).toBeCloseTo(0.9);
  });

  it("a zero-length drag is the same rect", () => {
    expect(movedBox(rect, 0, 0)).toEqual(rect);
  });

  const box = (o: Partial<BoxRow> = {}): BoxRow => ({
    id: "obj_1", ref: 0, kind: "new", src: null, tgt: { ...rect }, desc: "a bird", ...o,
  });

  it("only klein models read the table", () => {
    expect(modelSupportsBoxes("kokon-klein")).toBe(true);
    expect(modelSupportsBoxes("FLUX.3 Image Klein Q8")).toBe(true);
    expect(modelSupportsBoxes("kokon-turbo")).toBe(false);
    expect(modelSupportsBoxes("")).toBe(false);
    expect(modelSupportsBoxes(undefined)).toBe(false);
  });

  it("text-to-image rows are plain placements on the 0-1000 canvas", () => {
    const c = { ...emptyComposer(), refs: [], boxes: [
      box({ id: "obj_1", ref: null }),
      box({ id: "obj_2", ref: null, tgt: { x1: 0.5, y1: 0.5, x2: 0.9999, y2: 0.9999 }, desc: "text" }),
    ]};
    expect(boxRows(c)).toEqual([
      { id: "obj_1", bbox: [200, 100, 400, 300], desc: "a bird" },
      { id: "obj_2", bbox: [500, 500, 1000, 1000], desc: "text" },
    ]);
  });

  it("edit rows carry the keep / move / new / remove provenance against their reference", () => {
    const c = { ...emptyComposer(), refs: [ref(1), ref(2)], boxes: [
      box({ kind: "keep", src: { ...rect }, tgt: { ...rect } }),
      box({ id: "obj_2", kind: "move", ref: 1, src: { ...rect }, tgt: { x1: 0.5, y1: 0.5, x2: 0.9999, y2: 0.9999 } }),
      box({ id: "obj_3", kind: "new", desc: "a mug" }),
      box({ id: "obj_4", kind: "remove", src: { ...rect }, tgt: null }),
    ]};
    expect(boxRows(c)).toEqual([
      { id: "obj_1", from: "ref_image_0", src_bbox: [200, 100, 400, 300], tgt_bbox: [200, 100, 400, 300], desc: "a bird" },
      { id: "obj_2", from: "ref_image_1", src_bbox: [200, 100, 400, 300], tgt_bbox: [500, 500, 1000, 1000], desc: "a bird" },
      { id: "obj_3", from: "target", src_bbox: null, tgt_bbox: [200, 100, 400, 300], desc: "a mug" },
      { id: "obj_4", from: "ref_image_0", src_bbox: [200, 100, 400, 300], tgt_bbox: null, desc: "a bird" },
    ]);
  });

  it("drops boxes drawn on references that are no longer there", () => {
    const c = { ...emptyComposer(), refs: [ref(1)], boxes: [box(), box({ id: "obj_2", ref: 5 })] };
    expect(boxRows(c)).toEqual([
      { id: "obj_1", from: "target", src_bbox: null, tgt_bbox: [200, 100, 400, 300], desc: "a bird" },
    ]);
  });

  it("a blank-canvas placement becomes a target row when references are also edited", () => {
    const c = { ...emptyComposer(), refs: [ref(1)], boxes: [
      box({ id: "obj_1", kind: "keep", src: { ...rect }, tgt: { ...rect } }),
      box({ id: "obj_2", ref: null, kind: "new", desc: "a small brass teapot" }),
    ]};
    expect(boxRows(c)).toEqual([
      { id: "obj_1", from: "ref_image_0", src_bbox: [200, 100, 400, 300], tgt_bbox: [200, 100, 400, 300], desc: "a bird" },
      { id: "obj_2", from: "target", src_bbox: null, tgt_bbox: [200, 100, 400, 300], desc: "a small brass teapot" },
    ]);
  });

  it("a blank-canvas placement stays a plain row in a pure text-to-image", () => {
    const c = { ...emptyComposer(), refs: [], boxes: [box({ id: "obj_1", ref: null })] };
    expect(boxRows(c)).toEqual([
      { id: "obj_1", bbox: [200, 100, 400, 300], desc: "a bird" },
    ]);
  });

  it("no boxes, no table: the prompt is untouched", () => {
    expect(boxRows(emptyComposer())).toEqual([]);
    expect(appendBoxTable("a lamp", [])).toBe("a lamp");
  });

  it("the table is the caption, one space, the JSON array", () => {
    const rows = [{ id: "obj_1", bbox: [200, 100, 400, 300], desc: "a bird" }];
    expect(appendBoxTable("a lamp", rows)).toBe(`a lamp ${JSON.stringify(rows)}`);
  });

  it("buildRequest appends the table only for klein models", () => {
    const c = { ...emptyComposer(), prompt: "  a lamp  ", refs: [ref(1)], boxes: [box()] };
    const klein = buildRequest(c, undefined, "kokon-klein");
    expect(klein.prompt).toBe(`a lamp ${JSON.stringify(boxRows(c))}`);
    const turbo = buildRequest(c, undefined, "kokon-turbo");
    expect(turbo.prompt).toBe("a lamp");
  });

  it("splitBoxTable finds the trailing table and nothing else", () => {
    const rows = [{ id: "obj_1", bbox: [200, 100, 400, 300], desc: "a bird" }, { id: "obj_2", from: null, src_bbox: null, tgt_bbox: [500, 500, 600, 600], desc: "" }];
    const t = splitBoxTable(`a lamp on a bench ${JSON.stringify(rows)}`);
    expect(t).toEqual({ caption: "a lamp on a bench", rows: [{ id: "obj_1", bbox: [200, 100, 400, 300], desc: "a bird" }, { id: "obj_2", from: null, src_bbox: null, tgt_bbox: [500, 500, 600, 600] }] });
    expect(splitBoxTable("a lamp with [SALE] written on it")).toBeNull();
    expect(splitBoxTable(`a lamp ${JSON.stringify([{ id: "obj_1" }])}`)).toBeNull();
    expect(splitBoxTable(`a lamp ${JSON.stringify([1, 2, 3])}`)).toBeNull();
    expect(splitBoxTable("a lamp")).toBeNull();
  });
});

describe("active model data (task-043)", () => {
  const h3 = {
    label: "MiniMax H3 Image",
    sub: "slowest, best for high res images",
    model: "kokon-h3-image",
    modelName: "model-Q4_K_M.gguf",
    sample: {},
    promptBundle: "pup-h3",
    resolutions: ["auto", "1k", "2k", "4k"],
    supportsInpaint: false,
  } as unknown as ExternalModel;

  it("maxRefs reads the derived active model, not the stale profile", () => {
    const cfg = {
      activeProfile: "qwen-image-2.1",
      profiles: [{ id: "qwen-image-2.1", recommendedSettings: { max_references: 10 } }],
      activeModel: { model: "kokon-h3-image", maxReferences: 16, presetAreas: { fast: 4194304, balanced: 8388608, quality: 16777216 } },
    };
    // The service's derived data wins over the stale profile; an old service keeps the profile path.
    expect(maxRefs(cfg)).toBe(16);
    expect(maxRefs({ ...cfg, activeModel: undefined })).toBe(10);
    expect(maxRefs({ ...cfg, activeModel: null })).toBe(10);
  });

  it("quality options keep the historical strings for the qwen-area triple", () => {
    expect(qualityOptions([], null)).toEqual([
      { value: "fast", label: "Fast", sub: "~1 MP · fastest" },
      { value: "balanced", label: "Balanced", sub: "~1.5K" },
      { value: "quality", label: "Quality", sub: "native 2K · slowest" },
    ]);
    const q = qualityOptions([], { model: "x", presetAreas: { fast: 1_048_576, balanced: 2_359_296, quality: 4_194_304 } });
    expect(q.map((x) => x.sub)).toEqual(["~1 MP · fastest", "~1.5K", "native 2K · slowest"]);
  });

  it("quality options derive H3's tiers, marked native at the model's top tier", () => {
    const q = qualityOptions([h3], { model: "kokon-h3-image", presetAreas: { fast: 4194304, balanced: 8388608, quality: 16777216 } });
    expect(q.map((x) => x.sub)).toEqual(["~4 MP · fastest", "~8 MP", "native 16 MP · slowest"]);
  });

  it("the native mark needs the quality tier to be the model's top tier", () => {
    const capped = { ...h3, resolutions: ["auto", "1k", "2k"] } as ExternalModel;
    const q = qualityOptions([capped], { model: "kokon-h3-image", presetAreas: { fast: 4194304, balanced: 8388608, quality: 16777216 } });
    expect(q[2].sub).toBe("16 MP · slowest");
  });
});
