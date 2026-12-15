// Derived from miuuyy/codex-chatgpt-web
// src/adapters/chatgpt-web/model-selection.ts at f9ad4ae83a579287105ad822dd0c3e0029b04ef6.
import { activateChatGptEffortMenu, parseChatGptEffortSliderState, observedChatGptModel, readChatGptModelAnnouncements } from "./session";
import type { Locator, Page } from "patchright";
import {uiLabelPattern,parseEffortAnnouncement} from "./ui-localization";
import { activeComposer, composerText } from "./composer";
import { readChatGptEffortSnapshot, readCurrentEffortLabel, moveChatGptEffortSlider, chatGptEffortControls, requireChatGptEffortControl } from "./session";
import { readModelOptionRows, browserEffortIdFromLabel, browserModelFamilyFromLabel, modelPickerRoutes, modelVersionFromId, modelsFromDiscoveredEfforts, pickerModelId, resolveBrowserModel, type AccountCapabilities, type BrowserEffort, type BrowserModelPickerRow, type ResolvedBrowserModel } from "./models";
import { BrowserCompanionError, ModelOptionUnavailableError, browserStage } from "./errors";
import { canonicalChatGptConversationUrl } from "./protocol";
import { modelFallbacks } from "./model-fallback";
import {observeReadOnly} from "./observation";
import {withChatGptModelOptions} from "./model-picker";

type EffortMenu = Awaited<ReturnType<typeof activateChatGptEffortMenu>>;

function familyError(family: BrowserModelPickerRow, cause?: unknown): BrowserCompanionError {
  return new BrowserCompanionError(
    `ChatGPT model ${family} could not be selected and verified. The pending message was not sent. Check the model in the browser; refresh the model catalog and retry.`,
    "model_unavailable",
    { cause },
  );
}

async function familyOption(menu: EffortMenu, family: BrowserModelPickerRow,signal?:AbortSignal) {
  await observeReadOnly(readModelOptionRows(menu.menu),signal);
  return menu.menu.locator(`[role="menuitemradio"][data-browser-model-family="${family}"]`);
}

/** Model and effort are separate browser controls; a generic Pro label proves neither family. */
export async function selectChatGptModelFamily(
  menu: EffortMenu,
  family: BrowserModelPickerRow,
  activate: () => Promise<EffortMenu>,
  signal?:AbortSignal,
): Promise<EffortMenu> {
  try {
    signal?.throwIfAborted();
    const option = await familyOption(menu, family,signal);
    if (await option.count() > 1) throw familyError(family);
    if (await option.count() === 1 && (await option.getAttribute("aria-disabled") === "true" || await option.getAttribute("disabled") !== null)) {
      throw new ModelOptionUnavailableError(`ChatGPT model ${family} is unavailable`,family);
    }
    if (await option.count() === 1 && await option.getAttribute("aria-checked") === "true") return menu;
    await withChatGptModelOptions(menu,activate,async(scope,rows)=>{
      const candidate=scope.locator(`[role="menuitemradio"][data-browser-model-family="${family}"]`);
      if(await candidate.count()===0&&rows.some(row=>row.family)) {
        throw new ModelOptionUnavailableError(`ChatGPT model ${family} is not offered in this conversation`,family);
      }
      if(await candidate.count()!==1)throw familyError(family);
      if(await candidate.getAttribute("aria-disabled")==="true"||await candidate.getAttribute("disabled")!==null) {
        throw new ModelOptionUnavailableError(`ChatGPT model ${family} is unavailable`,family);
      }
      if(await candidate.getAttribute("aria-checked")!=="true") {
        await candidate.waitFor({state:"visible",timeout:5_000,signal});
        await candidate.click({timeout:5_000,signal});
      }
    },{signal,visible:true,changesModel:true});
    const selected=await activate();
    const confirmed=await withChatGptModelOptions(selected,activate,async(_scope,rows)=>rows,{signal});
    const checked=confirmed.value.filter(row=>row.checked&&row.family);
    if(checked.length!==1||checked[0]!.family!==family)throw familyError(family);
    return confirmed.menu;
  } catch (cause) {
    if (cause instanceof BrowserCompanionError) throw cause;
    throw familyError(family, cause);
  }
}

export function chatGptModelSelectionMatches(
  descriptions: readonly string[],
  model: string,
  effort: BrowserEffort,
  familyChecked: boolean,
  familyLabel: string | null,
  route = browserModelFamilyFromLabel(familyLabel ?? ""),
): boolean {
  if (!familyChecked || !route) return false;
  const observed = observedChatGptModel(descriptions,effort);
  if (observed === null) return false;
  if (!observed && !descriptions.some(text => {
    const label = parseEffortAnnouncement(text)?.label ?? text.trim();
    return label && browserEffortIdFromLabel(label) === effort;
  })) return false;
  const evidence = {id:effort,label:effort,index:null,available:true,reason:null,...observed};
  return modelsFromDiscoveredEfforts(route,[evidence],familyLabel??undefined).some(candidate => candidate.id === model);
}

export async function assertChatGptModelFamily(
  menu: EffortMenu,
  model: string,
  effort: BrowserEffort,
  effortIndex: number,
  settleMs = 0,
  signal?:AbortSignal,
): Promise<void> {
  const deadline = Date.now() + settleMs;
  do {
    const editor=await activeComposer(menu.menu.page());
    const controls=await chatGptEffortControls(editor.locator("xpath=ancestor::form[1]"));
    const activate=()=>activateChatGptEffortMenu(menu.menu.page(),controls.first());
    const {value:rows}=await withChatGptModelOptions(menu,activate,async(_scope,rows)=>rows);
    const checkedRows=rows.filter(row=>row.checked&&row.family);
    const selected = checkedRows.length === 1 ? checkedRows[0] : undefined;
    const state = parseChatGptEffortSliderState(
      await menu.slider.getAttribute("aria-valuemin"), await menu.slider.getAttribute("aria-valuemax"),
      await menu.slider.getAttribute("aria-valuenow"),
    );
    const descriptions = await readChatGptModelAnnouncements(menu.slider,signal);
    if (state && selected?.family && pickerModelId(selected.family) === model) {
      const slider = await readChatGptEffortSnapshot(menu.sliderContainer,1_000,signal);
      const label = slider.labels[slider.value-slider.min];
      if (label && slider.min === state.min && slider.value === state.value && slider.max === state.max) descriptions.push(label);
    }
    if (state && state.value === state.min + effortIndex
      && chatGptModelSelectionMatches(descriptions,model,effort,!!selected,selected?.label??null,selected?.family)) return;
    if (Date.now() >= deadline) break;
    await new Promise(resolve => setTimeout(resolve, 50));
  } while (true);
  throw new ModelOptionUnavailableError("ChatGPT did not verify the requested model and effort");
}

export interface SelectedBrowserModel extends ResolvedBrowserModel {
  selection: { url:string; label:string; origin?:number } | null;
}

async function thinkControls(form:Locator):Promise<Locator> {
  const semantic=form.locator('button[data-testid="think-button"],button[data-composer-navigation-target="reasoning"][aria-pressed]').filter({visible:true});
  return await semantic.count()?semantic:form.getByRole("button",{name:uiLabelPattern("thinkControl"),exact:true}).filter({visible:true});
}

async function setLunaThinkMode(
  composer: Locator,
  enabled: boolean,
  signal?: AbortSignal,
): Promise<void> {
  const form = composer.locator("xpath=ancestor::form[1]");
  const controls = await thinkControls(form);
  const count = await controls.count();
  if (count > 1) throw new BrowserCompanionError("ChatGPT exposed multiple Think controls", "model_unavailable");
  const action = { timeout:10_000, signal };
  const control = controls.first();
  let pressed = count === 1 ? await control.getAttribute("aria-pressed", action) : null;
  const target = enabled ? "true" : "false";
  if (count === 0 && !enabled) return;
  if (count === 1 && pressed !== "true" && pressed !== "false") {
    throw new BrowserCompanionError("ChatGPT Think control has no semantic state", "model_unavailable");
  }
  if ((await composerText(composer)).trim()) {
    throw new BrowserCompanionError("ChatGPT Think selection requires an empty composer", "external_interference");
  }
  if (pressed !== target) {
    if (count === 1) {
      await control.click(action);
    } else {
      await composer.focus(action);
      await composer.press("End", action);
      await composer.pressSequentially("/think", { ...action, delay:25 });
      const popup = form.page().locator('.popover[aria-busy="false"]').filter({ visible:true });
      const rows = popup.locator('.__menu-item[tabindex="0"]').filter({ visible:true });
      await rows.first().waitFor({ state:"visible", timeout:5_000, signal });
      if (await popup.count() !== 1 || await rows.count() !== 1) {
        throw new BrowserCompanionError("ChatGPT Think command is unavailable", "model_unavailable");
      }
      const row = rows.first();
      if (await row.getAttribute("data-highlighted", action) === null) await composer.press("ArrowDown", action);
      if (await row.getAttribute("data-highlighted", action) === null) {
        throw new BrowserCompanionError("ChatGPT Think command cannot be selected", "model_unavailable");
      }
      await composer.press("Enter", action);
    }
    const deadline = Date.now() + 5_000;
    while (Date.now() < deadline) {
      if (signal?.aborted) throw new DOMException("Browser action aborted", "AbortError");
      const current = await thinkControls(form);
      const currentCount = await current.count();
      if (currentCount > 1) throw new BrowserCompanionError("ChatGPT exposed multiple Think controls", "model_unavailable");
      pressed = currentCount === 1 ? await current.first().getAttribute("aria-pressed", action) : null;
      if (pressed === target) break;
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    if (pressed !== target) throw new BrowserCompanionError("ChatGPT did not retain the requested Think mode", "model_unavailable");
  }
  if ((await composerText(composer)).trim()) {
    throw new BrowserCompanionError("ChatGPT Think selection mutated the prompt draft", "external_interference");
  }
}

async function availableEffort(menu: EffortMenu, index: number,signal?:AbortSignal): Promise<Awaited<ReturnType<typeof readChatGptEffortSnapshot>>> {
  const state = await readChatGptEffortSnapshot(menu.sliderContainer,1_000,signal).catch(error => {
    throw new BrowserCompanionError(
      "ChatGPT effort availability could not be verified",
      "model_unavailable",
      { cause:error },
    );
  });
  if (index > state.max - state.min) {
    throw new BrowserCompanionError(`ChatGPT effort slider does not expose index ${index}`, "model_unavailable");
  }
  if (!state.available[index]) {
    throw new ModelOptionUnavailableError("ChatGPT locks the requested effort for this account");
  }
  return state;
}

/** Resolve only the requested effort on the selected destination family. */
async function requestedEffort(menu: EffortMenu, effort: string, cachedIndex: number | null | undefined, signal?: AbortSignal) {
  const state = await readChatGptEffortSnapshot(menu.sliderContainer,1_000,signal);
  const matches = state.labels.flatMap((label, index) => label && browserEffortIdFromLabel(label) === effort ? [index] : []);
  if (matches.length > 1) throw new Error("ChatGPT exposed duplicate effort labels");
  const direct = matches[0];
  if (direct !== undefined) {
    if (!state.available[direct]) throw new ModelOptionUnavailableError("ChatGPT locks the requested effort");
    return {id:effort, label:state.labels[direct]!, index:direct, available:true, reason:null};
  }
  if (state.available.every((available,index)=>!available || state.labels[index])) {
    throw new ModelOptionUnavailableError("ChatGPT did not expose the requested effort");
  }
  // Some picker versions label only the selected tick. Use a cached position as
  // a hint, verifying its live announcement; never treat the cache as authority.
  const currentLabel = await readCurrentEffortLabel(menu,signal);
  if (browserEffortIdFromLabel(currentLabel) === effort) {
    if (!state.available[state.value-state.min]) throw new ModelOptionUnavailableError("ChatGPT locks the requested effort");
    return {id:effort, label:currentLabel, index:state.value - state.min, available:true, reason:null};
  }
  const candidates = new Set<number>();
  if (cachedIndex != null && state.available[cachedIndex] && !state.labels[cachedIndex]) candidates.add(cachedIndex);
  state.labels.forEach((label, index) => { if (!label && state.available[index]) candidates.add(index); });
  for (const index of candidates) {
    if (state.min + index === state.value) continue;
    await moveChatGptEffortSlider(menu, state.min + index, signal);
    const live = await readChatGptEffortSnapshot(menu.sliderContainer,1_000,signal);
    if (live.min !== state.min || live.max !== state.max) throw new Error("ChatGPT changed its effort range");
    const label = await readCurrentEffortLabel(menu,signal);
    if (browserEffortIdFromLabel(label) === effort) return {id:effort, label, index, available:true, reason:null};
  }
  throw new ModelOptionUnavailableError("ChatGPT did not expose the requested effort");
}

export async function selectModelAndEffort(
  page: Page,
  model: string,
  effort: string,
  capabilities?: AccountCapabilities,
  signal?: AbortSignal,
  deferConfirmation=false,
): Promise<SelectedBrowserModel> {
  const family = modelVersionFromId(model);
  const luna = capabilities?.models.some(candidate => candidate.id === model && candidate.family === null)
    ? resolveBrowserModel(model, effort, capabilities) : null;
  const composer = await activeComposer(page, 30_000, signal);
  const form = composer.locator("xpath=ancestor::form[1]");
  const controls = await chatGptEffortControls(form);
  if (luna) {
    if (await controls.count() > 0) {
      throw new BrowserCompanionError("ChatGPT account changed from Luna-only to Sol during selection", "model_unavailable");
    }
    await setLunaThinkMode(composer, luna.lunaThink, signal);
    return { ...luna, selection:null };
  }
  const control = await requireChatGptEffortControl(form,signal,8_000).catch(error=>{
    signal?.throwIfAborted();
    throw new BrowserCompanionError("ChatGPT's model control did not finish loading; nothing was sent","model_unavailable",{cause:error});
  });
  const activate = () => browserStage("picker_open", "ChatGPT did not open its model/effort picker", () => activateChatGptEffortMenu(page, control, { signal, model, effort }));
  let menu = await activate();
  const {value:rows} = await withChatGptModelOptions(menu,activate,async(_scope,rows)=>rows,{signal});
  const routes = modelPickerRoutes(rows,model);
  const cachedIndex = capabilities?.models.find(candidate => candidate.id === model)
    ?.efforts.find(candidate => candidate.id === effort)?.index;
  let selected: {route:BrowserModelPickerRow;effortIndex:number;origin:number;target:number} | undefined;
  let unavailable: ModelOptionUnavailableError | undefined;
  for (const route of routes) {
    try {
      menu = await selectChatGptModelFamily(menu,route,activate,signal);
      const option = await requestedEffort(menu,effort,cachedIndex,signal);
      const slider = await availableEffort(menu,option.index,signal);
      const target = slider.min + option.index;
      await moveChatGptEffortSlider(menu,target,signal);
      await assertChatGptModelFamily(menu,model,effort,option.index,1_000,signal);
      selected = {route,effortIndex:option.index,origin:slider.min,target};
      break;
    } catch (error) {
      signal?.throwIfAborted();
      if (!(error instanceof ModelOptionUnavailableError)) {
        await page.keyboard.press("Escape").catch(() => {});
        throw error;
      }
      unavailable = error;
    }
  }
  if (!selected) {
    await page.keyboard.press("Escape").catch(() => {});
    throw unavailable ?? new ModelOptionUnavailableError("ChatGPT did not offer the requested model in this conversation",family);
  }
  const {effortIndex,origin,target} = selected;
  const selectedUrl = page.url();
  await page.keyboard.press("Escape");
  const label = (await control.innerText({timeout:1_500}).catch(()=>"")).trim();
  signal?.throwIfAborted();
  if (!label || await control.getAttribute("aria-expanded",{timeout:500}) !== "false") {
    throw new BrowserCompanionError("ChatGPT did not close the model picker with a selected effort", "model_unavailable");
  }
  if(!deferConfirmation){
    const confirmation = await activateChatGptEffortMenu(page, control,{signal});
    const confirmed = await availableEffort(confirmation, effortIndex,signal);
    if (confirmed.min !== origin || confirmed.value !== target) {
      throw new BrowserCompanionError("ChatGPT did not persist the requested effort", "model_unavailable");
    }
    await assertChatGptModelFamily(confirmation, model, effort, effortIndex, 1_000,signal);
    await page.keyboard.press("Escape");
  }
  return { id:model, family:family??selected.route, effort, effortIndex, lunaThink:false, selection:{ url:selectedUrl, label, origin } };
}

export async function selectAvailableModelAndEffort(
  page:Page,model:string,effort:string,capabilities?:AccountCapabilities,signal?:AbortSignal,
  verifyFallbackDestination?:()=>Promise<void>,
  deferConfirmation=false,
):Promise<SelectedBrowserModel> {
  const missingFamilies=new Set<string>();
  const candidates=[{model,effort},...modelFallbacks(model,effort)];
  for (let index=0;index<candidates.length;index++) {
    const candidate=candidates[index]!;
    const family=modelVersionFromId(candidate.model);
    if (family&&missingFamilies.has(family)&&!capabilities?.models.some(option=>option.id===candidate.model&&option.family===null)) continue;
    signal?.throwIfAborted();
    if (index>0) { await verifyFallbackDestination?.(); await page.keyboard.press("Escape"); }
    try { return await selectModelAndEffort(page,candidate.model,candidate.effort,capabilities,signal,deferConfirmation); }
    catch(error) {
      signal?.throwIfAborted();
      if (!(error instanceof ModelOptionUnavailableError)) throw error;
      if (error.unavailableFamily) missingFamilies.add(error.unavailableFamily);
    }
  }
  await page.keyboard.press("Escape").catch(()=>{});
  throw new ModelOptionUnavailableError("The preferred ChatGPT model and all supported fallbacks are unavailable; the message was not sent");
}

export async function assertSelectedModelAndEffort(
  page: Page,
  selected: SelectedBrowserModel,
  signal?: AbortSignal,
  newChat = false,
): Promise<void> {
  const composer = await activeComposer(page, 30_000, signal);
  if (selected.effortIndex === null) {
    await setLunaThinkMode(composer, selected.lunaThink, signal);
    return;
  }
  if (!selected.selection || (!newChat && page.url() !== selected.selection.url
    && canonicalChatGptConversationUrl(page.url()) !== canonicalChatGptConversationUrl(selected.selection.url))) {
    throw new BrowserCompanionError("ChatGPT changed the selected conversation before Send", "external_interference");
  }
  const controls = await chatGptEffortControls(composer.locator("xpath=ancestor::form[1]"));
  if (await controls.count() !== 1) throw new BrowserCompanionError("ChatGPT model control changed before Send", "model_unavailable");
  const control = controls.first();
  if ((await control.innerText()).trim() !== selected.selection.label
    || await control.getAttribute("aria-expanded") !== "false") {
    throw new BrowserCompanionError("ChatGPT did not retain the selected model and effort", "external_interference");
  }
  const menu = await activateChatGptEffortMenu(page, control,{signal});
  try {
    const confirmed=await availableEffort(menu, selected.effortIndex,signal);
    if(confirmed.value!==confirmed.min+selected.effortIndex
      ||selected.selection.origin!==undefined&&confirmed.min!==selected.selection.origin)
      throw new BrowserCompanionError("ChatGPT did not retain the requested effort before Send","model_unavailable");
    await assertChatGptModelFamily(menu, selected.id, selected.effort, selected.effortIndex,0,signal);
  } finally {
    await page.keyboard.press("Escape");
  }
}
