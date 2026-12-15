import {expect,test} from 'bun:test';
import {execFile} from 'node:child_process';
import {promisify} from 'node:util';
import {mkdir,writeFile} from 'node:fs/promises';
import {dirname,join,resolve} from 'node:path';
test.skipIf(process.env.CODEXIFY_TEST_BROWSER_COMPANION_CHROME!=='1')('paired sends and recovery reloads can proceed without DOMContentLoaded',async()=>{
 const project=resolve(import.meta.dirname,'..');
 const bundle=await Bun.build({entrypoints:[join(project,'scripts','navigation-readiness-smoke.ts')],target:'node',packages:'external'});expect(bundle.success).toBe(true);
 const entry=join(project,'node_modules/.cache/navigation-readiness.mjs');await mkdir(dirname(entry),{recursive:true});await writeFile(entry,await bundle.outputs[0]!.text());
 const {stdout}=await promisify(execFile)('node',[entry],{cwd:project,timeout:120000,windowsHide:true});expect(JSON.parse(stdout.trim().split(/\r?\n/).at(-1)!)).toMatchObject({ok:true,committedPageCanSend:true,sameThreadReloadCanSend:true,uncommittedPageRejected:true,renderedPageSurvivesNavigationTimeout:true,wrongThreadRejected:true,wrongAccountRejected:true,missingComposerRejected:true,cancellationPreserved:true,transportFailurePreserved:true,userDraftReplaced:true,sends:4,timeouts:7});
},125000);
