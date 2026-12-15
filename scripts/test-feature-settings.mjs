import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {createRequire} from 'node:module';
import {fileURLToPath} from 'node:url';
import test from 'node:test';
import {ownerHtml,routeOwner} from './owner-chat-source.mjs';

const {chromium}=createRequire(new URL('../browser-companion/package.json',import.meta.url))('patchright');
const chromeRoot=new URL(`../browser-companion/.browsers/${process.platform}-${process.arch}/`,import.meta.url);
const chrome=JSON.parse(readFileSync(new URL('chrome-executable.json',chromeRoot)));
const launch=()=>chromium.launch({executablePath:fileURLToPath(new URL(chrome.executable,chromeRoot))});
const example=JSON.parse(readFileSync(new URL('../codexify.config.example.json',import.meta.url)));
const switches=[
  'agentChat.features.agentTeams','agentChat.features.externalAgentControl','agentChat.features.autoMode',
  'agentChat.features.conversationRecovery',
  'agentChat.automation.recoveryEnhancements',
  'agentChat.automation.primeFileMaterialization',
  'agentChat.automation.retryTimings.infiniteRetries',
];
const at=(value,path)=>path.split('.').reduce((value,key)=>value?.[key],value);

test('browser simplicity offers Off, Simplified, and Bones while retaining the legacy saved choice',{timeout:30000},async()=>{
  const browser=await launch();
  try {
    const page=await browser.newPage();page.setDefaultTimeout(5000);await page.clock.install();
    let document={agentChat:{automation:{minimalUi:true}}},revision=1;
    const defaults=structuredClone(example);defaults.agentChat.automation.browserSimplicity='simplified';
    const snapshot=()=>({document,defaults,fieldSchema:example,raw:JSON.stringify(document),revision:String(revision),restartRequired:revision>1,
      fastSetup:{changes:{'agentChat.automation.recoveryEnhancements':true},applied:false}});
    await routeOwner(page,'http://127.0.0.1:43273/**',route=>{
      const request=route.request(),path=new URL(request.url()).pathname;
      if(path==='/')return route.fulfill({contentType:'text/html',body:ownerHtml});
      if(path==='/api/global')return route.fulfill({json:{version:'2.3.15',settingsAvailable:true}});
      if(path==='/api/chats')return route.fulfill({json:{chats:[],serverTimeMs:Date.now()}});
      if(path==='/api/settings'&&request.method()==='GET')return route.fulfill({json:snapshot()});
      if(path==='/api/settings'){
        const body=request.postDataJSON();assert.equal(body.revision,String(revision));
        if(body.raw!=null)document=JSON.parse(body.raw);
        else for(const [key,value] of Object.entries(body.changes)){
          assert.equal(key,'agentChat.automation.browserSimplicity');
          if(value===null)delete document.agentChat.automation.browserSimplicity;
          else document.agentChat.automation.browserSimplicity=value;
        }
        revision++;return route.fulfill({json:snapshot()});
      }
      return route.fulfill({status:404});
    });
    await page.goto('http://127.0.0.1:43273/#test-token');
    await page.getByRole('button',{name:'Codexify settings',exact:true}).click();
    const dialog=page.getByRole('dialog',{name:'Codexify settings'});
    await dialog.locator('#settings-form .setting-row').first().waitFor();
    assert.equal(await dialog.getByRole('button',{name:'Apply fast setup'}).count(),0);
    await dialog.getByRole('button',{name:'Browser',exact:true}).click();
    assert.equal(await dialog.getByRole('button',{name:'Apply fast setup'}).count(),0);
    await dialog.getByRole('searchbox',{name:'Search settings'}).fill('Browser simplicity');
    const level=dialog.getByLabel('agentChat.automation.browserSimplicity',{exact:true});
    assert.deepEqual(await level.locator('option').allTextContents(),['Simplified (default)','Off','Simplified','Bones — maximum simplicity']);
    assert.equal(await level.inputValue(),'');
    if(process.env.CODEXIFY_UI_SCREENSHOT)await page.screenshot({path:process.env.CODEXIFY_UI_SCREENSHOT,fullPage:true});
    for(const choice of ['bones','simplified','off','']){
      await level.selectOption(choice);await page.clock.fastForward(700);
      await dialog.getByText('Saved. Restart Codexify to apply changes.',{exact:true}).waitFor();
      assert.equal(document.agentChat.automation.browserSimplicity,choice||undefined);
      assert.equal(document.agentChat.automation.minimalUi,true,'Legacy value survives edits and default reset');
    }
    assert.equal(await dialog.locator('[data-setting-row="agentChat.automation.minimalUi"]').count(),0);
  }finally{await browser.close();}
});

test('all added settings start off, persist explicit choices, and reset to off',{timeout:60000},async()=>{
  const browser=await launch();
  try {
    const page=await browser.newPage();page.setDefaultTimeout(5000);await page.clock.install();
    const errors=[];page.on('pageerror',error=>errors.push(error.message));
    let document={},revision=1;const writes=[];
    const snapshot=()=>({document,defaults:example,fieldSchema:example,raw:JSON.stringify(document),revision:String(revision),restartRequired:revision>1});
    await routeOwner(page,'http://127.0.0.1:43271/**',route=>{
      const request=route.request(),path=new URL(request.url()).pathname;
      if(path==='/')return route.fulfill({contentType:'text/html',body:ownerHtml});
      if(path==='/api/global')return route.fulfill({json:{version:'2.3.15',settingsAvailable:true}});
      if(path==='/api/chats')return route.fulfill({json:{chats:[],serverTimeMs:Date.now()}});
      if(path==='/api/settings'&&request.method()==='GET')return route.fulfill({json:snapshot()});
      if(path==='/api/settings'){
        const body=request.postDataJSON();assert.equal(body.revision,String(revision));writes.push(body);
        if(body.raw!=null)document=JSON.parse(body.raw);
        else for(const [key,value] of Object.entries(body.changes)){
          const parts=key.split('.');let target=document;
          for(const part of parts.slice(0,-1))target=target[part]??={};
          target[parts.at(-1)]=value;
        }
        revision++;return route.fulfill({json:snapshot()});
      }
      return route.fulfill({status:404});
    });
    await page.goto('http://127.0.0.1:43271/#test-token');
    await page.getByRole('button',{name:'Codexify settings',exact:true}).click();
    const dialog=page.getByRole('dialog',{name:'Codexify settings'});
    for(const path of switches){
      assert.equal(at(example,path),false,path);
      await dialog.getByRole('searchbox',{name:'Search settings'}).fill(path);
      const row=dialog.locator(`[data-setting-row="${path}"]`),group=row.getByRole('group');
      await row.waitFor();assert.equal(await group.getByRole('button',{name:'Off (default)',exact:true}).getAttribute('aria-pressed'),'true',path);
      for(const [label,value] of [['On',true],['Off',false],['Off (default)',undefined]]){
        await group.getByRole('button',{name:label,exact:true}).click();await page.clock.fastForward(700);
        await dialog.getByText('Saved. Restart Codexify to apply changes.',{exact:true}).waitFor();
        assert.equal(at(document,path),value,`${path} ${label}`);
        assert.equal(await group.getByRole('button',{name:label,exact:true}).getAttribute('aria-pressed'),'true');
      }
    }
    assert.equal(writes.length,switches.length*3);assert.deepEqual(errors,[]);
    assert.doesNotMatch(ownerHtml,/agents-board|agents\.txt/);
  }finally{await browser.close();}
});

test('agent and Auto mode controls require feature settings and no board is exposed',{timeout:30000},async()=>{
  const browser=await launch();
  try{
    const page=await browser.newPage();page.setDefaultTimeout(5000);await page.clock.install();
    const id='e'.repeat(64);let features={};
    await routeOwner(page,'http://127.0.0.1:43272/**',route=>{
      const path=new URL(route.request().url()).pathname;
      if(path==='/')return route.fulfill({contentType:'text/html',body:ownerHtml});
      if(path==='/api/global')return route.fulfill({json:{version:'2.3.15',settingsAvailable:true}});
      if(path==='/api/chats')return route.fulfill({json:{chats:[{id,title:'Feature fixture',workspace:'fixture',lastEntryEnd:0,lastEntryAtMs:Date.now(),totalToolCalls:0}],serverTimeMs:Date.now()}});
      if(path.endsWith('/automation'))return route.fulfill({json:{enabled:true,features,pairing:{status:'verified'},agents:{allowDelegation:false,children:[]},goal:null,action:{status:'idle'},selection:{model:'test',effort:'high'},catalog:{models:[]},companion:{authenticated:true,status:'idle'},presence:{},serverTimeMs:Date.now()}});
      if(path.endsWith('/agents'))return route.fulfill({json:{allowDelegation:false,workers:[]}});
      return route.fulfill({json:{_meta:{'io.github.devnoname120/codexify/markdown-chat':{chat_file:'/fixture/CHAT.md',revision:'0',messages:[],delivered_through:0,read_through:0,total_tool_calls:0,server_time_ms:Date.now(),has_more:false}}}});
    });
    await page.goto('http://127.0.0.1:43272/#test-token');
    await page.getByText('Feature fixture',{exact:true}).click();
    await page.locator('#automation-agents').waitFor({state:'attached'});
    assert.equal(await page.locator('#automation-agents').isVisible(),false);
    assert.equal(await page.locator('#automation-auto-mode').isVisible(),false);
    features={agentTeams:true,autoMode:true};await page.clock.fastForward(2000);
    await page.locator('#automation-agents').waitFor({state:'visible'});
    await page.locator('#automation-auto-mode').waitFor({state:'visible'});
    await page.locator('#automation-agents').click();
    assert.equal(await page.locator('#agents-editor').isVisible(),true);
    assert.equal(await page.locator('[data-worker="readOnly"]').isChecked(),false);
    assert.equal(await page.getByRole('button',{name:'Shared board',exact:true}).count(),0);
    features={};await page.clock.fastForward(2000);
    await page.locator('#automation-agents').waitFor({state:'hidden'});
    assert.equal(await page.locator('#agents-editor').isVisible(),false);
  }finally{await browser.close();}
});
