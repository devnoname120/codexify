// Derived from miuuyy/codex-chatgpt-web
// src/chatgpt-session.ts at f9ad4ae83a579287105ad822dd0c3e0029b04ef6.
// Keep selector and verification changes structurally reviewable against upstream.
import type { Locator, Page } from "patchright";
import {observeReadOnly} from "./observation";
import {localizedEffortId,parseEffortAnnouncement,uiLabels,uiLabelPattern} from "./ui-localization";
import { composerText } from "./composer";
import {BrowserCompanionError,ModelOptionUnavailableError,browserStage} from "./errors";
import {withChatGptModelOptions} from "./model-picker";
import { browserEffortIdFromLabel, modelPickerRoutes, modelVersionFromId, modelsFromDiscoveredEfforts, pickerModelId, readModelOptionRows, type AccountCapabilities, type BrowserModelPickerRow, type DiscoveredBrowserEffort, type DiscoveredBrowserModel } from "./models";
import { selectChatGptModelFamily } from "./model-selection";

export const CHATGPT_TEMPORARY_CHAT_URL = "https://chatgpt.com/?temporary-chat=true";
export const CHATGPT_SAVED_CHAT_URL = "https://chatgpt.com/";

export function chatGptNewChatUrl(useSavedChats = false): string {
  return useSavedChats ? CHATGPT_SAVED_CHAT_URL : CHATGPT_TEMPORARY_CHAT_URL;
}
export const CHATGPT_COMPOSER_SELECTOR = [
  '[data-testid="prompt-textarea"]',
  "#prompt-textarea",
  '[contenteditable="true"][data-lexical-editor="true"]',
  'form[data-chatgpt-composer] [data-composer-markdown][contenteditable="true"][role="textbox"]',
].join(", ");
export const CHATGPT_EFFORT_CONTROL_SELECTOR = [
  'button[data-codexify-effort-control="true"][aria-haspopup="menu"]',
  'button[aria-haspopup="menu"][data-tone="neutral"]',
  'button[data-testid="model-switcher-dropdown-button"][aria-haspopup="menu"]',
  'button[data-composer-navigation-target="reasoning"][aria-haspopup="menu"]',
].join(", ");
const effortControlMessages=["effortInstant","effortMedium","effortHigh","effortExtraHigh","effortPro"] as const;
const effortControlLabel=new RegExp(effortControlMessages.map(key=>uiLabelPattern(key).source).join("|"),"iu");

/** A fallback still belongs to this form and names a known localized effort. */
export async function chatGptEffortControls(form:Locator):Promise<Locator> {
  const known=form.locator(CHATGPT_EFFORT_CONTROL_SELECTOR).filter({visible:true});
  if(await known.evaluateAll(nodes=>nodes.length))return known;
  const candidates=form.locator('button[aria-haspopup="menu"][aria-controls]');
  await candidates.evaluateAll((buttons,pattern)=>{
    const label=new RegExp(pattern,"iu");
    for(const button of buttons) {
      button.removeAttribute("data-browser-effort-control");
      const text=(button.textContent??"").normalize("NFKC").replace(/\p{Cf}/gu,"").replace(/\s+/g," ").trim();
      if(label.test(text))button.setAttribute("data-browser-effort-control","true");
    }
  },effortControlLabel.source);
  return form.locator('button[data-browser-effort-control="true"]').filter({visible:true});
}

export async function requireChatGptEffortControl(form:Locator,signal?:AbortSignal,timeoutMs=10_000):Promise<Locator> {
  return browserStage("effort_control_lookup","ChatGPT did not expose one owned model/effort control",async()=>{
    const deadline=Date.now()+timeoutMs;
    do {
      signal?.throwIfAborted();
      const controls=await chatGptEffortControls(form),count=await controls.evaluateAll(nodes=>nodes.length);
      if(count===1)return controls.first();
      if(count>1)throw new BrowserCompanionError("ChatGPT exposed multiple model/effort controls in its composer","selector_drift");
      await new Promise(resolve=>setTimeout(resolve,50));
    }while(Date.now()<deadline);
    throw new Error("Model/effort control was not found");
  });
}
export const CHATGPT_EFFORT_MENU_SELECTOR = [
  '[data-testid="composer-intelligence-picker-content"]:has([role="menuitemradio"], [data-model-reasoning-effort-slider])',
  '[role="menu"]:has([role="menuitemradio"], [data-model-reasoning-effort-slider])',
  '[role="group"]:has([role="menuitemradio"], [data-model-reasoning-effort-slider])',
  '[role="menu"]:has([data-model-picker-power-slider])',
].join(", ");
export const CHATGPT_EFFORT_ITEM_SELECTOR = '[role="menuitemradio"]';
export const CHATGPT_EFFORT_SLIDER_CONTAINER_SELECTOR = '[data-model-reasoning-effort-slider], [data-model-picker-power-slider]';
export const CHATGPT_EFFORT_SLIDER_SELECTOR = '[data-model-reasoning-effort-slider] [role="slider"], [data-model-picker-power-slider] [role="slider"]';
export const CHATGPT_EFFORT_SLIDER_MAX_OPTIONS = 16;

/** Model identity precedes the localized slider position; punctuation is not language-specific. */
export function parseChatGptModelAnnouncement(text: string, effortHint?: string): {
  version: string; name?: string; mode: string;
} | undefined {
  const normalized = text.normalize("NFKC").replace(/\p{Cf}/gu, "").replace(/\s+/g, " ").trim();
  const match = /^(?:GPT[\p{Pd}\s]?)?([1-9]\d{0,3}(?:\.\d{1,4}){0,3})\s+([^\p{P}]+)(?:\p{P}|$)/iu.exec(normalized);
  if (!match) return undefined;
  const label = match[2]!.trim();
  const named = /^([a-z][a-z0-9]{0,23})\s+(.+)$/i.exec(label);
  if (named && !localizedEffortId(label) && (localizedEffortId(named[2]!)
    || (effortHint && browserEffortIdFromLabel(named[2]!) === effortHint)
    || /^(sol|luna|astra)$/i.test(named[1]!))) {
    return { version:match[1]!, name:named[1]!.toLowerCase(), mode:named[2]! };
  }
  return { version:match[1]!, mode:label };
}

/** undefined means only effort text was shown. null means the evidence disagrees. */
export function observedChatGptModel(descriptions:readonly string[], effort:string):{
  observedModelVersion:string; observedModelName?:string;
} | null | undefined {
  const models = descriptions.map(text => parseChatGptModelAnnouncement(text,effort)).filter(model => model !== undefined);
  const first = models[0];
  if (!first) return undefined;
  const names = new Set(models.flatMap(model => model.name ? [model.name] : []));
  if (names.size > 1 || models.some(model => model.version !== first.version || browserEffortIdFromLabel(model.mode) !== effort)) return null;
  return {observedModelVersion:first.version,observedModelName:[...names][0]};
}

/** Read model evidence only from the slider's own active picker. */
export async function readChatGptModelAnnouncements(slider: Locator,signal?:AbortSignal): Promise<string[]> {
  return observeReadOnly(slider.evaluate(element => {
    const doc = element.ownerDocument;
    const descriptions = (element.closest('[role="menuitem"]')?.getAttribute("aria-describedby") ?? "")
      .split(/\s+/).filter(Boolean).map(id => doc.getElementById(id)?.textContent ?? "");
    const valueText = element.getAttribute("aria-valuetext");
    if (valueText) descriptions.push(valueText);
    // Some accounts now announce only the effort ("Pro, 5 of 5"); the model
    // version is shown in the picker header as adjacent text nodes ("6" + "Pro").
    const menu = element.closest('[role="menu"]');
    const rendered = (node: Element): boolean => {
      for (let parent: Element | null = node; parent; parent = parent.parentElement) {
        if (parent.matches('[hidden], [inert], [aria-hidden="true"]')) return false;
        const style = getComputedStyle(parent);
        if (style.display === "none" || style.visibility === "hidden" || style.opacity === "0") return false;
      }
      return true;
    };
    const headers = [...(menu?.querySelectorAll('[data-model-picker-view-toggle="true"]') ?? [])]
      .filter(header => header.closest('[role="menu"]') === menu && rendered(header));
    if (headers.length > 1) throw new Error("ChatGPT model picker exposes multiple active model headers");
    if (headers.length === 1) {
      const content = headers[0]!.querySelector("[data-menu-row-content]") ?? headers[0]!;
      const words: string[] = [];
      const walker = doc.createTreeWalker(content, NodeFilter.SHOW_TEXT);
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        if (node.parentElement && rendered(node.parentElement)) {
          const word = node.textContent?.trim();
          if (word) words.push(word);
        }
      }
      descriptions.push(words.join(" "));
    }
    return descriptions;
  }),signal);
}
/** Resolve only inside the verified composer's form; multiple submitters are an error. */
export const CHATGPT_SEND_BUTTON_SELECTOR = '[data-testid="send-button"]:not(:has(svg use[href*="#voice-"])), button[type="submit"]:not(:has(svg use[href*="#voice-"]))';
export const CHATGPT_STOP_BUTTON_SELECTOR = '[data-testid="stop-button"], [data-testid="end-turn-button"], button[aria-label="End turn"], form[data-chatgpt-composer] button[type="button"]:is('+uiLabels('stopControl').map(label=>'[aria-label='+JSON.stringify(label)+']').join(',')+')';
// The new footer is shared with user messages. Response extraction additionally requires
// this control to FOLLOW the last assistant answer, excluding the user's earlier footer.
export const CHATGPT_COMPLETION_ACTION_SELECTOR = 'button[data-testid="copy-turn-action-button"], [data-turn-key] .turn-action-controls button';
export const CHATGPT_ASSISTANT_TURN_SELECTOR = [
  '[data-testid^="conversation-turn-"][data-turn="assistant"]:not([data-turn-key] *)',
  '[data-testid^="conversation-turn-"][data-message-author-role="assistant"]:not([data-turn-key] *)',
  '[data-testid^="conversation-turn-"]:has([data-message-author-role="assistant"]):not([data-turn-key] *)',
  '[data-turn-key]:has([data-conversation-role="assistant"], [data-chatgpt-agent-turn-start])',
].join(", ");
export const CHATGPT_USER_TURN_SELECTOR = [
  '[data-testid^="conversation-turn-"][data-turn="user"]:not([data-turn-key] *)',
  '[data-testid^="conversation-turn-"][data-message-author-role="user"]:not([data-turn-key] *)',
  '[data-testid^="conversation-turn-"]:has([data-message-author-role="user"]):not([data-turn-key] *)',
  '[data-turn-key]:has([data-user-message-bubble])',
].join(", ");

/** The new renderer groups both roles under the user's stable turn key. */
export function chatGptAssistantTurnSelector(identity: string): string {
  const prefix = "group:assistant:";
  return identity.startsWith(prefix)
    ? `[data-turn-key=${JSON.stringify(identity.slice(prefix.length))}]:has([data-conversation-role="assistant"], [data-chatgpt-agent-turn-start])`
    : `[data-turn-id=${JSON.stringify(identity)}]`;
}

export interface ChatGptEffortSliderState {
  min: number;
  max: number;
  value: number;
}

export interface ChatGptEffortActivation {
  method: "already-open" | "click" | "pointerdown";
  menu: Locator;
  sliderContainer: Locator;
  slider: Locator;
}

export function chatGptEffortSlider(page: Page): { sliderContainer: Locator; slider: Locator } {
  const sliderContainer = page.locator(CHATGPT_EFFORT_SLIDER_CONTAINER_SELECTOR).filter({ visible: true });
  // The current picker keeps ARIA values on a zero-width, aria-hidden semantic input.
  // Its visible container proves the active surface; the input proves the effort range.
  return { sliderContainer, slider: sliderContainer.locator('[role="slider"]') };
}

function effortMenuSelectorForId(menuId: string): string {
  return `[id=${JSON.stringify(menuId)}]`;
}

export async function chatGptEffortMenuForControl(page: Page, control: Locator): Promise<Locator> {
  const menuId = await control.getAttribute("aria-controls",{timeout:500}).catch(() => null);
  if (menuId) return page.locator(effortMenuSelectorForId(menuId));
  const controlId = await control.getAttribute("id",{timeout:500}).catch(() => null);
  if (controlId) return page.locator(`[role="menu"][aria-labelledby~=${JSON.stringify(controlId)}]`).filter({ visible: true });
  return page.locator(CHATGPT_EFFORT_MENU_SELECTOR).filter({ visible: true });
}

async function visibleEffortSurface(
  page: Page,
  control: Locator,
): Promise<Omit<ChatGptEffortActivation, "method"> | undefined> {
  // The exit animation keeps a closed menu's slider visible after Escape. Read the
  // owner state first: selecting that outgoing range races its removal from the DOM.
  const expanded = await control.getAttribute("aria-expanded",{timeout:500}).catch(() => null);
  const state = await control.getAttribute("data-state",{timeout:500}).catch(() => null);
  if (expanded === "false" || state === "closed") return undefined;
  const menu = await chatGptEffortMenuForControl(page, control);
  if (!await menu.isVisible().catch(() => false)) return undefined;
  const sliderContainer = menu.locator(CHATGPT_EFFORT_SLIDER_CONTAINER_SELECTOR).filter({ visible:true });
  if (!await sliderContainer.isVisible().catch(() => false)) return undefined;
  return { menu, sliderContainer, slider:sliderContainer.locator('[role="slider"]') };
}

async function waitForEffortSurface(
  page: Page,
  control: Locator,
  timeoutMs: number,
  signal?:AbortSignal,
  model?: string,
  effort?: string,
): Promise<Omit<ChatGptEffortActivation, "method"> | undefined> {
  const deadline = Date.now() + timeoutMs;
  let openedModelView = false;
  let offeredOtherModels = false;
  let sawRateLimitedEffortMenu = false;
  do {
    signal?.throwIfAborted();
    const surface = await observeReadOnly(visibleEffortSurface(page, control),signal);
    if (surface) return surface;
    const menu = await chatGptEffortMenuForControl(page,control);
    if (await observeReadOnly(menu.isVisible().catch(()=>false),signal)) {
      const rows = typeof menu.getByRole === "function"
        ? await observeReadOnly(readModelOptionRows(menu), signal).catch(() => [])
        : [];
      const effortRows = rows.flatMap(row => {
        const id = localizedEffortId(row.label);
        return id ? [{ ...row, effortId: id }] : [];
      });
      const disabledEfforts = effortRows.filter(row => !row.available);
      const enabledEfforts = effortRows.filter(row => row.available);
      if (disabledEfforts.length > 0 && enabledEfforts.length === 0
        && (!effort || effort !== "low" || disabledEfforts.some(row => row.effortId === effort))) {
        sawRateLimitedEffortMenu = true;
      }
      if (!openedModelView) {
        const checked = menu.locator('[role="menuitemradio"][aria-checked="true"]').filter({visible:true});
        let choice = checked;
        if (model && await checked.count() === 0) {
          offeredOtherModels = rows.some(row => row.available && row.family);
          const [route] = modelPickerRoutes(rows,model);
          if (route) choice = menu.locator(
            '[role="menuitemradio"][data-browser-model-family=' + JSON.stringify(route) + ']',
          ).filter({visible:true});
        }
        const count = await observeReadOnly(choice.evaluateAll(nodes=>nodes.filter(node=>
          !node.closest('[inert],[aria-hidden="true"]')
          && node.getAttribute("aria-disabled")!=="true" && !node.hasAttribute("disabled")).length),signal);
        if (count === 1 && await choice.count() === 1) {
          // An open model list may have no checked row, such as after retiring
          // or rolling over the previous model. Use the requested model then.
          signal?.throwIfAborted();
          await choice.click({timeout:Math.max(1,deadline-Date.now()),signal});
          openedModelView = true;
        }
      }
    }
    if (Date.now() >= deadline) {
      if (sawRateLimitedEffortMenu) {
        throw new BrowserCompanionError(
          "ChatGPT usage limit reached: reasoning and Pro models are disabled until your limit resets",
          "rate_limited",
        );
      }
      if (model && offeredOtherModels && !openedModelView) {
        throw new ModelOptionUnavailableError("ChatGPT did not offer the requested model in this conversation",modelVersionFromId(model));
      }
      return undefined;
    }
    await new Promise(resolveSleep => setTimeout(resolveSleep, 50));
  } while (true);
}

async function clearGhostEffortState(page: Page, control: Locator): Promise<void> {
  const expanded = await control.getAttribute("aria-expanded",{timeout:500}).catch(() => null);
  const state = await control.getAttribute("data-state",{timeout:500}).catch(() => null);
  if (expanded === "true" || state === "open") {
    await control.press("Escape",{timeout:1_000}).catch(() => {});
  }
}

export async function activateChatGptEffortMenu(
  page: Page,
  control: Locator,
  options: { settleMs?: number; signal?:AbortSignal; model?:string; effort?:string } = {},
): Promise<ChatGptEffortActivation> {
  options.signal?.throwIfAborted();
  // Presentation attributes can change while opening the picker. Keep the
  // verified control addressable without relying on its closed-state styling.
  await control.evaluate(element=>element.setAttribute("data-codexify-effort-control","true"),undefined,{timeout:1_500});
  options.signal?.throwIfAborted();
  const openSurface = await observeReadOnly(visibleEffortSurface(page, control),options.signal);
  if (openSurface) return { method: "already-open", ...openSurface };

  const settleMs = options.settleMs ?? 3_000;
  await clearGhostEffortState(page, control);
  options.signal?.throwIfAborted();
  await control.click({ force: true, timeout: Math.max(1, settleMs),signal:options.signal });
  const clickedSurface = await waitForEffortSurface(page,control,settleMs,options.signal,options.model,options.effort);
  if (clickedSurface) return { method: "click", ...clickedSurface };

  await clearGhostEffortState(page, control);
  options.signal?.throwIfAborted();
  await control.dispatchEvent("pointerdown", {
    button: 0,
    buttons: 1,
    pointerType: "mouse",
    isPrimary: true,
  },{timeout:Math.max(1,settleMs)});
  const pointerSurface = await waitForEffortSurface(page,control,settleMs,options.signal,options.model,options.effort);
  if (pointerSurface) return { method: "pointerdown", ...pointerSurface };
  throw new Error(
    "ChatGPT effort control did not expose its owned menu or structural slider after click and primary pointerdown",
  );
}

function safeIntegerAttribute(value: string | null): number | undefined {
  if (value === null || !/^-?\d+$/.test(value)) return undefined;
  const parsed = Number(value);
  return Number.isSafeInteger(parsed) ? parsed : undefined;
}

export function parseChatGptEffortSliderState(
  rawMin: string | null,
  rawMax: string | null,
  rawValue: string | null,
): ChatGptEffortSliderState | undefined {
  const min = safeIntegerAttribute(rawMin);
  const max = safeIntegerAttribute(rawMax);
  const value = safeIntegerAttribute(rawValue);
  if (min === undefined || max === undefined || value === undefined) return undefined;
  const optionCount = max - min + 1;
  if (optionCount < 1 || optionCount > CHATGPT_EFFORT_SLIDER_MAX_OPTIONS) return undefined;
  if (value < min || value > max) return undefined;
  return { min, max, value };
}

export async function readChatGptEffortSnapshot(
  sliderContainer: Locator,
  timeoutMs = 1_000,
  signal?:AbortSignal,
): Promise<ChatGptEffortSliderState & { available: boolean[]; labels: (string | null)[] }> {
  const deadline = Date.now() + timeoutMs;
  do {
    // Read the range, selection and locks in one DOM revision. Separate Playwright
    // reads can straddle hydration and combine a five-step range with four ticks.
    const snapshot = await observeReadOnly(sliderContainer.evaluate(container => {
      const sliders = container.querySelectorAll('[role="slider"]');
      const slider = sliders.length === 1 ? sliders[0] : undefined;
      const power = container.hasAttribute("data-model-picker-power-slider")
        && Boolean(container.querySelector('[data-orientation="horizontal"][aria-disabled="false"]'));
      return {
        min: slider?.getAttribute("aria-valuemin") ?? null,
        max: slider?.getAttribute("aria-valuemax") ?? null,
        value: slider?.getAttribute("aria-valuenow") ?? null,
        sliderCount: sliders.length,
        lockedScale: Boolean(container.querySelector('[data-orientation="horizontal"][data-locked="true"]')),
        locks: Array.from(container.querySelectorAll("[data-selected]"), tick =>
          tick.getAttribute("data-locked") ?? (power ? "false" : null)),
        labels: Array.from(container.querySelectorAll("[data-selected]"), tick =>
          (tick.getAttribute("aria-label") ?? tick.getAttribute("title") ?? tick.textContent)?.trim() || null),
      };
    }),signal);
    const state = parseChatGptEffortSliderState(snapshot.min, snapshot.max, snapshot.value);
    if (!state && snapshot.sliderCount === 0 && snapshot.lockedScale) {
      throw new BrowserCompanionError("ChatGPT usage limit reached: effort slider is locked until your limit resets", "rate_limited");
    }
    if (!state) throw new Error("ChatGPT effort slider exposed an invalid ARIA range");
    if (snapshot.locks.some(lock => lock !== "true" && lock !== "false")) break;
    if (snapshot.locks.length === state.max - state.min + 1) {
      return { ...state, available: snapshot.locks.map(lock => lock === "false"), labels:snapshot.labels };
    }
    if (Date.now() >= deadline) break;
    await new Promise(resolve => setTimeout(resolve, 50));
  } while (true);
  throw new Error("ChatGPT effort availability could not be verified from its slider ticks");
}

export function chatGptEffortLabelFromAnnouncement(text: string, state: ChatGptEffortSliderState, effortHint?:string): string | undefined {
  const announcement=parseEffortAnnouncement(text);
  if(!announcement||announcement.position!==state.value-state.min+1||announcement.total!==state.max-state.min+1)return undefined;
  return parseChatGptModelAnnouncement(announcement.label,effortHint)?.mode??announcement.label;
}

export async function readCurrentEffortLabel(menu: ChatGptEffortActivation,signal?:AbortSignal): Promise<string> {
  const deadline = Date.now() + 1_000;
  do {
    const state = await readChatGptEffortSnapshot(menu.sliderContainer,1_000,signal);
    const tickLabel = state.labels[state.value - state.min];
    const effortHint = tickLabel ? browserEffortIdFromLabel(tickLabel) : undefined;
    const valueText = await observeReadOnly(menu.slider.getAttribute("aria-valuetext",{timeout:1_500}),signal);
    if (valueText?.trim()) {
      const counted = chatGptEffortLabelFromAnnouncement(valueText, state,effortHint);
      if (counted) return counted;
      if (!parseEffortAnnouncement(valueText)) {
        return parseChatGptModelAnnouncement(valueText,effortHint)?.mode ?? valueText.trim();
      }
    }
    const labels = (await readChatGptModelAnnouncements(menu.slider,signal))
      .map(text => chatGptEffortLabelFromAnnouncement(text,state,effortHint)).filter((label): label is string => Boolean(label));
    if (new Set(labels).size === 1) return labels[0]!;
    if (Date.now() >= deadline) break;
    await new Promise(resolve => setTimeout(resolve, 50));
  } while (true);
  throw new Error("ChatGPT did not announce the selected effort's label and position");
}

export async function moveChatGptEffortSlider(
  menu: ChatGptEffortActivation,
  target: number,
  signal?: AbortSignal,
): Promise<void> {
  let state = await readChatGptEffortSnapshot(menu.sliderContainer,1_000,signal);
  const { min, max } = state;
  if (target < min || target > max || !state.available[target - min]) throw new Error("ChatGPT locks the requested effort");
  const control = menu.slider.locator("xpath=ancestor::*[@role='menuitem'][1]");
  while (state.value !== target) {
    if (signal?.aborted) throw new DOMException("Browser action aborted", "AbortError");
    const direction = Math.sign(target - state.value);
    const before = state.value;
    await control.press(direction > 0 ? "ArrowRight" : "ArrowLeft", { timeout:5_000, signal });
    const deadline = Date.now() + 5_000;
    do {
      state = await readChatGptEffortSnapshot(menu.sliderContainer,1_000,signal);
      if (state.min !== min || state.max !== max || !state.available[target - min]) throw new Error("ChatGPT changed its effort range or availability");
      if (state.value !== before) break;
      await new Promise(resolve => setTimeout(resolve, 50));
    } while (Date.now() < deadline);
    if ((state.value - before) * direction <= 0 || (state.value - target) * direction > 0) {
      throw new Error("ChatGPT did not move its effort slider toward the requested position");
    }
  }
}

export async function discoverChatGptEfforts(menu: ChatGptEffortActivation, signal?:AbortSignal, usePickerLabels=false): Promise<DiscoveredBrowserEffort[]> {
  const initial = await readChatGptEffortSnapshot(menu.sliderContainer,1_000,signal);
  const efforts: DiscoveredBrowserEffort[] = [];
  try {
    for (let index = 0; index < initial.available.length; index += 1) {
      signal?.throwIfAborted();
      const available = initial.available[index]!;
      let label = initial.labels[index];
      if (available) {
        await moveChatGptEffortSlider(menu, initial.min + index,signal);
        const live = usePickerLabels ? await readChatGptEffortSnapshot(menu.sliderContainer,1_000,signal) : undefined;
        label = live?.labels[index] ?? await readCurrentEffortLabel(menu,signal);
      }
      // An unlabeled locked tick does not establish an effort name. Do not invent one.
      if (!label) continue;
      const id = browserEffortIdFromLabel(label);
      if (efforts.some(effort => effort.id === id)) throw new Error("ChatGPT exposed duplicate effort labels");
      const observed = available ? observedChatGptModel(await readChatGptModelAnnouncements(menu.slider,signal),id) : undefined;
      if (observed === null) continue;
      efforts.push({ id, label, index, available, reason:available ? null : "not_available_for_account",...observed });
    }
  } finally {
    // The caller may have released its operation deadline. Never start a new
    // picker mutation after cancellation, including a well-intended restore.
    if(!signal?.aborted)await moveChatGptEffortSlider(menu, initial.value,signal);
  }
  if (efforts.length === 0) throw new Error("ChatGPT did not expose any discoverable effort labels");
  return efforts;
}

async function anyVisible(locator: Locator): Promise<boolean> {
  const count = await locator.count();
  for (let index = 0; index < count; index += 1) {
    if (await locator.nth(index).isVisible().catch(() => false)) return true;
  }
  return false;
}

export async function assertAuthenticatedChatGptPage(page: Page): Promise<void> {
  const composer = page.locator(
    CHATGPT_COMPOSER_SELECTOR,
  );
  if (!await anyVisible(composer)) {
    throw new Error("ChatGPT authentication could not be verified: no visible composer is present");
  }
}

export async function assertTemporaryChatPage(page: Page): Promise<void> {
  await assertNewChatPage(page);
}

export async function assertNewChatPage(page: Page, useSavedChats = false): Promise<void> {
  const url = new URL(page.url());
  const expected = new URL(chatGptNewChatUrl(useSavedChats));
  if (url.origin !== expected.origin || url.pathname !== expected.pathname
    || (url.searchParams.get("temporary-chat") === "true") === useSavedChats) {
    throw new Error(`ChatGPT left the requested new ${useSavedChats ? "saved" : "Temporary"} Chat surface (${page.url()})`);
  }
}

export async function detectChatGptAccountCapabilities(
  page: Page,
  options: { selectorTimeoutMs?: number; stableAbsenceMs?: number; signal?:AbortSignal; onProgress?:(step:string)=>void } = {},
): Promise<AccountCapabilities> {
  options.signal?.throwIfAborted();
  options.onProgress?.("waiting for effort control");
  const composers = page.locator(CHATGPT_COMPOSER_SELECTOR).filter({ visible: true });
  const composer = composers;
  const composerForm = composer.locator("xpath=ancestor::form[1]");
  let effortButton = await chatGptEffortControls(composerForm);
  const deadline = Date.now() + (options.selectorTimeoutMs ?? 30_000);
  const stableAbsenceMs = options.stableAbsenceMs ?? 3_000;
  let absenceSince: number | undefined;
  let presenceObservations = 0;
  while (true) {
    options.signal?.throwIfAborted();
    effortButton=await chatGptEffortControls(composerForm);
    const effortCount=await observeReadOnly(effortButton.evaluateAll(nodes=>nodes.length),options.signal);
    if(effortCount>1)throw new BrowserCompanionError("ChatGPT exposed multiple model/effort controls in its composer","selector_drift",{phase:"effort_control_lookup"});
    const effortVisible = effortCount===1;
    if (effortVisible) {
      presenceObservations += 1;
      absenceSince = undefined;
      if (presenceObservations >= 2) break;
      await new Promise(resolveSleep => setTimeout(resolveSleep, 100));
      continue;
    }
    presenceObservations = 0;
    const composerReady = await observeReadOnly(composers.count(),options.signal).then(count => count === 1);
    const formReady = await observeReadOnly(composerForm.count(),options.signal).then(count => count === 1);
    const documentReady = await observeReadOnly(page.evaluate(() => document.readyState === "complete"),options.signal);
    if (composerReady && formReady && documentReady) {
      absenceSince ??= Date.now();
    } else {
      absenceSince = undefined;
    }
    if (Date.now() >= deadline) {
      // ChatGPT can mount a usable composer before the account's model list arrives.
      // A short absence is not a capability result; use the complete inspection budget.
      if (absenceSince !== undefined && Date.now() - absenceSince >= stableAbsenceMs) {
        throw new BrowserCompanionError("ChatGPT did not expose discoverable model and effort controls","selector_drift",{phase:"effort_control_lookup"});
      }
      throw new BrowserCompanionError("ChatGPT account capability probe did not reach a stable composer state","selector_drift",{phase:"composer_lookup"});
    }
    await new Promise(resolveSleep => setTimeout(resolveSleep, 100));
  }
  if ((await observeReadOnly(composerText(composer),options.signal)).trim()) throw new Error("ChatGPT capability discovery requires an empty composer");
  options.onProgress?.("opening model picker");
  let menu = await browserStage("picker_open","ChatGPT did not open its effort picker",()=>activateChatGptEffortMenu(page, effortButton,{signal:options.signal}));
  let originalFamily: BrowserModelPickerRow | undefined;
  let originalValue: number | undefined;
  try {
    options.onProgress?.("reading models");
    const {value:rows} = await withChatGptModelOptions(menu,()=>activateChatGptEffortMenu(page,effortButton,{signal:options.signal}),async(_scope,rows)=>rows,{signal:options.signal});
    const modelFamilies = [...new Set(rows.flatMap(row=>row.family&&row.available?[row.family]:[]))];
    if (modelFamilies.length === 0) throw new BrowserCompanionError("ChatGPT model picker did not expose a supported model family","model_unavailable",{phase:"model_identity"});
    const checked=rows.filter(row=>row.checked&&row.family);
    originalFamily=checked.length===1?checked[0]!.family:undefined;
    if (!originalFamily) throw new BrowserCompanionError("ChatGPT did not identify its selected model family","model_unavailable",{phase:"model_identity"});
    originalValue = (await readChatGptEffortSnapshot(menu.sliderContainer,1_000,options.signal)).value;
    const models = new Map<string, DiscoveredBrowserModel>();
    for (const family of modelFamilies) {
      options.signal?.throwIfAborted();
      options.onProgress?.(`reading efforts ${family}`);
      menu = await selectChatGptModelFamily(menu, family, () => activateChatGptEffortMenu(page, effortButton,{signal:options.signal}),options.signal);
      const familyLabel=rows.find(row=>row.family===family)?.label;
      const efforts = await browserStage("effort_selection","ChatGPT could not inspect the model's effort range",
        ()=>discoverChatGptEfforts(menu,options.signal,!!pickerModelId(family)));
      for (const model of modelsFromDiscoveredEfforts(family, efforts, familyLabel)) {
        const previous = models.get(model.id);
        const merged = new Map(previous?.efforts.map(effort => [effort.id,effort]));
        for (const effort of model.efforts) {
          const existing = merged.get(effort.id);
          if (!existing?.available) merged.set(effort.id,effort);
        }
        models.set(model.id,{...model,efforts:[...merged.values()]});
      }
    }
    const catalog = [...models.values()];
    const astra = models.get("gpt-6-astra");
    const sol = models.get("gpt-6-sol");
    if (astra && sol) {
      catalog.splice(catalog.indexOf(astra),1);
      catalog.splice(catalog.indexOf(sol),0,astra);
    }
    return { models:catalog };
  } finally {
    try {
      if (!options.signal?.aborted && originalFamily !== undefined && originalValue !== undefined) {
        options.onProgress?.("restoring picker");
        menu = await selectChatGptModelFamily(menu, originalFamily, () => activateChatGptEffortMenu(page, effortButton,{signal:options.signal}),options.signal);
        await moveChatGptEffortSlider(menu, originalValue,options.signal);
      }
    } finally {
      if(!options.signal?.aborted)await effortButton.press("Escape",{timeout:1_000,signal:options.signal}).catch(() => {});
    }
  }
}
