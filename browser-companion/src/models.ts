import { createHash } from "node:crypto";
import type {Locator} from "patchright";
import {localizedEffortId,ambiguousEffortLabel,normalizeUiLabel,uiLabelPattern} from "./ui-localization";
import { capabilityCatalogSchema, protocolBuild, type CapabilityCatalog, type EffortCapability, type ModelCapability } from "./protocol";

export type BrowserEffort = string;
export type BrowserModelFamily = string;
export type BrowserModelPickerRow = string;

// Match the identity format, independent of the versions ChatGPT currently offers.
const versionSource = "[1-9]\\d{0,3}(?:\\.\\d{1,4}){0,3}";
const nameSource = "[a-z][a-z0-9]{0,23}";
const numberedModelLabel = new RegExp("^(?:GPT[\\p{Pd}\\s]?)?("+versionSource+")(?:\\s+(?!Pro(?:\\s|$))("+nameSource+"))?(?:\\s+(Pro))?$","iu");
const numberedModelSlug = new RegExp("^(?:gpt-)?("+versionSource+")(?:-("+nameSource+"))?(?:-(pro))?$","i");
const latestModelLabel = uiLabelPattern("latestModel");

export function browserModelFamilyFromLabel(label: string): BrowserModelPickerRow | undefined {
  const normalized = normalizeUiLabel(label);
  if (latestModelLabel.test(normalized)) return "latest";
  const match = numberedModelLabel.exec(normalized);
  return match?.slice(1).filter(Boolean).join("-").toLowerCase();
}

export function modelVersionFromId(id: string): BrowserModelFamily | undefined {
  return id.startsWith("gpt-") ? numberedModelSlug.exec(id)?.[1] : undefined;
}

export function pickerModelId(route: BrowserModelPickerRow): string | undefined {
  if (route === "latest") return "picker-latest";
  if (route.startsWith("picker:")) return "picker-" + createHash("sha256").update(route).digest("hex").slice(0,32);
}

export function modelPickerRoutes(rows: Awaited<ReturnType<typeof readModelOptionRows>>, model: string): BrowserModelPickerRow[] {
  const version = modelVersionFromId(model);
  const preferred = model.slice(4);
  const exact = rows.flatMap(row => row.available && row.family
    && (pickerModelId(row.family) === model || version && row.family.split("-")[0] === version) ? [row.family] : []);
  return [...new Set([
    ...exact.filter(route => route === preferred),
    ...exact.filter(route => route !== preferred),
    ...rows.flatMap(row => version && row.available && row.family === "latest" ? [row.family] : []),
  ])];
}

/** Read identity and selection in one DOM revision; descriptions are not model names. */
export async function readModelOptionRows(menu:Locator):Promise<{family:BrowserModelPickerRow|undefined;label:string;checked:boolean;available:boolean}[]> {
  return menu.getByRole("menuitemradio",{includeHidden:true}).evaluateAll((elements,patterns)=>elements.map(element=>{
    const clone=element.cloneNode(true) as Element;
    for(const description of clone.querySelectorAll('[data-menu-row-description],[data-model-retirement-notice],[data-testid="model-retirement-notice"],svg'))description.remove();
    const primary=clone.querySelector('[data-menu-row-label],[data-model-label]')??clone;
    const normalizeText = (node: Node) => (node.textContent??"").normalize("NFKC").replace(/\p{Cf}/gu,"").replace(/\s+/g," ").trim();
    const labelPattern = new RegExp(patterns.label,"iu");
    const latestPattern = new RegExp(patterns.latest,"iu");
    let label = normalizeText(primary);
    // A model title and its subtitle can be separate elements without semantic
    // attributes. Follow the title's leading subtree and leave later text alone.
    let title: Node | undefined = primary;
    while (title && !labelPattern.test(label) && !latestPattern.test(label)) {
      title = Array.from(title.childNodes).find(child => normalizeText(child));
      if (title) {
        const text = normalizeText(title);
        if (labelPattern.test(text) || latestPattern.test(text)) label = text;
      }
    }
    const handle=element.getAttribute('data-model-id')??element.getAttribute('data-model-slug');
    const identity=handle??element.getAttribute('data-model-family')??element.getAttribute('data-family');
    const stable = new RegExp(patterns.slug,"i").exec(identity??"");
    const named = labelPattern.exec(label);
    const stableName = stable?.[2]?.toLowerCase();
    const namedName = named?.[2]?.toLowerCase();
    const name = namedName ?? (stableName === "pro" ? undefined : stableName);
    const version = named?.[1] ?? stable?.[1];
    const pro = named?.[3] || stable?.[3] || stableName === "pro";
    const conflict = stable && named && (stable[1] !== named[1]
      || stableName && stableName !== "pro" && namedName && stableName !== namedName);
    let family: string | undefined;
    if (latestPattern.test(label)) family = "latest";
    else if (!conflict && version) family = [version,name,pro ? "pro" : undefined].filter(Boolean).join("-");
    else if (!conflict && label) {
      // Keep unfamiliar model rows addressable by the provider handle, or by
      // their exact label when ChatGPT does not give the row a stable handle.
      const providerId = handle?.trim();
      family = providerId ? "picker:id:" + encodeURIComponent(providerId) : "picker:label:" + encodeURIComponent(label);
    }
    if (family && stable && !named && family !== "latest") label = "GPT-" + stable[1];
    if(family)element.setAttribute('data-browser-model-family',family);else element.removeAttribute('data-browser-model-family');
    return {family,label,checked:element.getAttribute('aria-checked')==='true',
      available:element.getAttribute('aria-disabled')!=='true'&&!element.hasAttribute('disabled')};
  }),{slug:numberedModelSlug.source,label:numberedModelLabel.source,latest:latestModelLabel.source});
}

export interface AccountCapabilities {
  models: readonly DiscoveredBrowserModel[];
}

export interface DiscoveredBrowserEffort extends EffortCapability {
  index: number | null;
  lunaThink?: boolean;
  observedModelName?: string;
  observedModelVersion?: string;
}

export interface DiscoveredBrowserModel {
  id: string;
  label: string;
  family: BrowserModelFamily | null;
  efforts: readonly DiscoveredBrowserEffort[];
}

export interface ResolvedBrowserModel {
  id: string;
  family: BrowserModelFamily | null;
  effort: BrowserEffort;
  effortIndex: number | null;
  lunaThink: boolean;
}

/** Compatibility aliases preserve saved selections; they never create capabilities. */
export function browserEffortIdFromLabel(label: string): string {
  const normalized = normalizeUiLabel(label).toLowerCase();
  if(ambiguousEffortLabel(normalized))throw new Error("ChatGPT effort label has ambiguous locale translations");
  const known=localizedEffortId(normalized);
  if(known)return known;
  if (!normalized) throw new Error("ChatGPT effort label is empty");
  return `effort-${createHash("sha256").update(normalized).digest("hex").slice(0, 24)}`;
}

export function modelsFromDiscoveredEfforts(
  family: BrowserModelPickerRow,
  efforts: readonly DiscoveredBrowserEffort[],
  pickerLabel?:string,
): DiscoveredBrowserModel[] {
  const row = numberedModelSlug.exec(family);
  const label = numberedModelLabel.exec(normalizeUiLabel(pickerLabel??""));
  const models = new Map<string, DiscoveredBrowserModel>();
  const pickerId = pickerModelId(family);
  if (pickerId && pickerLabel && efforts.length) {
    models.set(pickerId,{id:pickerId,label:pickerLabel,family,efforts});
  }
  for (const effort of row || family === "latest" ? efforts : []) {
    // A Latest row is a route. Only the live announcement establishes its version.
    const version = effort.observedModelVersion ?? row?.[1];
    if (!version || row && version !== row[1]) continue;
    const rowName = label?.[2] ?? row?.[2];
    const observedName = effort.observedModelName ?? (row?.[1] === version && rowName?.toLowerCase() !== "pro" ? rowName : undefined);
    const isAstra = version === "6" && effort.id === "max" && (!observedName || observedName.toLowerCase() === "astra");
    const name = isAstra ? "Astra" : observedName;
    // Keep the existing saved ID for an unnamed numeric row. The label uses only picker evidence.
    const id = "gpt-" + version + "-" + (name?.toLowerCase() ?? "sol");
    const existing = models.get(id);
    const displayName = name ? " " + name[0]!.toUpperCase() + name.slice(1).toLowerCase() : "";
    models.set(id,{id,label:"GPT-"+version+displayName,family:version,efforts:[...(existing?.efforts??[]),effort]});
  }
  return [...models.values()];
}

function catalogRevision(accountFingerprint: string, models: readonly ModelCapability[]): string {
  const digest = createHash("sha256");
  digest.update("codexify-browser-catalog-v1\0");
  digest.update(accountFingerprint);
  digest.update("\0");
  digest.update(JSON.stringify(models));
  return digest.digest("hex");
}

export function buildCapabilityCatalog(
  capabilities: AccountCapabilities,
  accountFingerprint: string,
  build = protocolBuild("development"),
): CapabilityCatalog {
  if (!/^[A-Za-z0-9_.-]{1,256}$/.test(accountFingerprint)) {
    throw new Error("ChatGPT account fingerprint is invalid");
  }
  const models: ModelCapability[] = capabilities.models.map(model => ({
    id:model.id, label:model.label,
    efforts:model.efforts.map(({ id, label, available, reason }) => ({ id, label, available, reason })),
  }));
  return capabilityCatalogSchema.parse({
    protocolVersion:1,
    build,
    accountFingerprint,
    catalogRevision:catalogRevision(accountFingerprint, models),
    models,
  });
}

export function resolveBrowserModel(
  model: string,
  effort: string,
  capabilities: AccountCapabilities,
): ResolvedBrowserModel {
  const discovered = capabilities.models.find(candidate => candidate.id === model);
  if (!discovered) throw new Error(`ChatGPT model was not discovered for this account: ${model}`);
  const option = discovered.efforts.find(candidate => candidate.id === effort);
  if (!option) throw new Error(`ChatGPT effort was not discovered for ${discovered.label}: ${effort}`);
  if (!option.available) throw new Error(`ChatGPT ${option.label} effort is not available for this account`);
  return {
    id:discovered.id,
    family:discovered.family,
    effort:option.id,
    effortIndex:option.index,
    lunaThink:option.lunaThink === true,
  };
}
