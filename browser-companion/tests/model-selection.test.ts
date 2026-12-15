import { expect, test } from "bun:test";
import {createDocument} from "@mixmark-io/domino";
import { browserEffortIdFromLabel, pickerModelId } from "../src/models";
import { chatGptModelSelectionMatches, selectChatGptModelFamily } from "../src/model-selection";
import {BrowserCompanionError} from "../src/errors";

function selectedMenu(label:string,identity?:string):Parameters<typeof selectChatGptModelFamily>[0] {
  const doc=createDocument('<button role="menuitemradio" aria-checked="true"></button>');
  const element=doc.querySelector('button')!;element.textContent=label;
  if(identity)element.setAttribute('data-model-family',identity);
  const rows={evaluateAll:async(fn:(elements:Element[],arg:unknown)=>unknown,arg:unknown)=>fn([element as unknown as Element],arg)};
  const menu={
    getByRole:()=>rows,
    locator:(selector:string)=>selector.includes('data-browser-model-family')?{
      count:async()=>doc.querySelectorAll(selector).length,
      getAttribute:async(name:string)=>element.getAttribute(name),
    }:{count:async()=>1,getAttribute:async()=>"advanced"},
  };
  return {menu} as unknown as Parameters<typeof selectChatGptModelFamily>[0];
}

test("model family selection recognizes only the exact supported UI rows", async () => {
  for (const [label, accepted] of [
    ["Latest", false], ["最新", false], ["최신", false], ["GPT-6 Pro", false], ["6", true],
    ["GPT-5.6 Sol", false], ["Model preview", false], ["Latest preview", false],
  ] as const) {
    const menu=selectedMenu(label);
    const selection = selectChatGptModelFamily(menu, "6", async () => menu);
    if (accepted) expect(await selection).toBe(menu);
    else await expect(selection).rejects.toBeInstanceOf(BrowserCompanionError);
  }
});

test("Numbered and Latest rows require distinct model evidence", async () => {
  const exact = selectedMenu("GPT‑7.1 Terra", "gpt-7.1-terra");
  expect(await selectChatGptModelFamily(exact, "7.1-terra", async () => exact)).toBe(exact);
  const latest = selectedMenu("最新", "gpt-6.2-sol");
  expect(await selectChatGptModelFamily(latest, "latest", async () => latest)).toBe(latest);
  expect(chatGptModelSelectionMatches(["GPT‑6.2 Sol High, 3 of 5."], "gpt-6.2-sol", "high", true, "Latest")).toBeTrue();
  expect(chatGptModelSelectionMatches(["High, 3 of 4."], "gpt-6.2-sol", "high", true, "GPT‑6.2")).toBeTrue();
  expect(chatGptModelSelectionMatches(["High, 3 of 5."], "gpt-6.2-sol", "high", true, "Latest")).toBeFalse();
  expect(chatGptModelSelectionMatches(["GPT-6 Sol High, 3 of 5."], "gpt-6.2-sol", "high", true, "Latest")).toBeFalse();
  expect(chatGptModelSelectionMatches(["GPT-6.2 Sol Pro, 5 of 5."], "gpt-6.2-sol", "max", true, "Latest")).toBeTrue();
  expect(chatGptModelSelectionMatches(["6 Pro, 5 of 5."], "gpt-6-astra", "max", true, "Latest")).toBeTrue();
});

test("an unfamiliar model is verified by its exact checked row and effort", () => {
  const route = "picker:id:research-preview";
  const id = pickerModelId(route)!;
  expect(chatGptModelSelectionMatches(["High"],id,"high",true,"Research Preview",route)).toBeTrue();
  expect(chatGptModelSelectionMatches(["High"],id,"high",true,"Updated title",route)).toBeTrue();
  expect(chatGptModelSelectionMatches(["High"],id,"high",true,"Research Preview","picker:id:another-model")).toBeFalse();
  expect(chatGptModelSelectionMatches(["Medium"],id,"high",true,"Research Preview",route)).toBeFalse();
  expect(chatGptModelSelectionMatches(["High"],"picker-latest","high",true,"Latest")).toBeTrue();
});

test("family confirmation requires exact version, Sol/Astra mode, and Pro semantics", () => {
  expect(chatGptModelSelectionMatches(["GPT-5.5 Sol Pro, 5 of 5."], "gpt-5.5-sol", "max", true, "Latest")).toBeTrue();
  expect(chatGptModelSelectionMatches(["GPT-5.5 High, 3 of 5."], "gpt-5.5-sol", "high", true, "Latest")).toBeTrue();
  expect(chatGptModelSelectionMatches(["5.6 High, 3 of 5."], "gpt-5.6-sol", "high", true, "Latest")).toBeTrue();
  expect(chatGptModelSelectionMatches(["GPT-6 Sol Extra High, 4 of 5."], "gpt-6-sol", "xhigh", true, "Latest")).toBeTrue();
  expect(chatGptModelSelectionMatches(["6 Pro, 5 of 5."], "gpt-6-astra", "max", true, "Latest")).toBeTrue();
  expect(chatGptModelSelectionMatches(["GPT-5.6 Sol Pro, 5 of 5."], "gpt-5.6-sol", "max", true, "Latest")).toBeTrue();
  expect(chatGptModelSelectionMatches(["5.6 Extra High, 4 of 5."], "gpt-6-sol", "xhigh", true, "Latest")).toBeFalse();
  expect(chatGptModelSelectionMatches(["GPT-6 Astra High, 3 of 5."], "gpt-6-sol", "high", true, "Latest")).toBeFalse();
  expect(chatGptModelSelectionMatches(["6 Sol Pro, 5 of 5."], "gpt-6-astra", "max", true, "Latest")).toBeFalse();
  expect(chatGptModelSelectionMatches(["6 Pro, 5 of 5.", "5.6 Pro, 5 of 5."], "gpt-6-astra", "max", true, "Latest")).toBeFalse();
});

test("GPT-5.5 remains selectable when its retirement notice is part of the radio name", async () => {
  for (const label of ["GPT-5.5", "GPT-5.5 Sol", "GPT-5.5Leaving on October 14", "GPT-5.5 Leaving on October 14"]) {
    const menu=selectedMenu(label,"5.5");
    expect(await selectChatGptModelFamily(menu, label.endsWith(" Sol") ? "5.5-sol" : "5.5", async () => menu)).toBe(menu);
  }
});

test("effort-only announcements use the checked family without overriding explicit version evidence", () => {
  const current = ["Pro, 5 of 5.", "Use Left and Right arrow keys to adjust power", "Pro"];
  expect(chatGptModelSelectionMatches(current, "gpt-6-astra", "max", true, "GPT-6")).toBeTrue();
  expect(chatGptModelSelectionMatches(current, "gpt-6-astra", "max", false, "GPT-6")).toBeFalse();
  expect(chatGptModelSelectionMatches(current, "gpt-6-sol", "high", true, "GPT-6")).toBeFalse();
  expect(chatGptModelSelectionMatches(current, "gpt-6-astra", "max", true, "Latest")).toBeFalse();
  expect(chatGptModelSelectionMatches(["High, 3 of 5.", "High"], "gpt-5.5-sol", "high", true, "GPT-5.5")).toBeTrue();
  expect(chatGptModelSelectionMatches(["GPT-5.6 Sol Pro, 5 of 5."], "gpt-6-astra", "max", true, "GPT-6")).toBeFalse();
  expect(chatGptModelSelectionMatches(["Use Left and Right arrow keys to adjust power"], "gpt-6-sol", "high", true, "GPT-6")).toBeFalse();
});


test("newly discovered effort labels can be verified without accepting the wrong selected effort", () => {
  const id = browserEffortIdFromLabel("Deep");
  expect(chatGptModelSelectionMatches(["Deep, 2 of 3.", "Deep"], "gpt-5.5-sol", id, true, "GPT-5.5")).toBeTrue();
  expect(chatGptModelSelectionMatches(["Balanced, 2 of 3.", "Balanced"], "gpt-5.5-sol", id, true, "GPT-5.5")).toBeFalse();
  expect(chatGptModelSelectionMatches(["5.6 Medium, 2 of 5."], "gpt-5.6-sol", "high", true, "Latest")).toBeFalse();
});
