import {test} from 'node:test'
import assert from 'node:assert/strict'
import {existsSync,writeFileSync} from 'node:fs'
import {attach} from './feedback.mjs'
import {observeScript,readStamp,withScratch,captureJSX} from './camera.mjs'
import vm from 'node:vm'

const move='photoshop_move_layer', read='photoshop_get_state', inspect='photoshop_inspect_canvas'
const result={content:[{type:'text',text:'ok'}],structuredContent:{edited:true}}
function fake({edit,preview}={}) {
  const events=[],methods=new Map()
  for(const name of [move,read,'photoshop_close_document']) methods.set(name,{tool:{name,description:'stock',inputSchema:{properties:{}}},handler:async args=>{
    events.push([name,args])
    return edit?edit(args):result
  }})
  const registry={list:()=>[...methods.values()].map(d=>d.tool),register:(n,d)=>methods.set(n,d),
    execute:(n,args)=>methods.get(n).handler(args)}
  const run=async()=>77
  attach(registry,run,async (fn,t,opt,dir)=>{
    events.push(['preview',t.id,dir])
    if(preview)await preview(t)
    return {info:{id:t.id,width:1900,height:3000},overview:{type:'image',data:'test',mimeType:'image/jpeg'}}
  })
  return {call:registry.execute,events}
}
const pictures=r=>r.content.filter(b=>b.type==='image').length
test('resolves a null ID before editing and removes feedback flags',async()=>{
 const {call,events}=fake()
 const r=await call(move,{document_id:null,deltaX:8,compare:true})
 assert.equal(pictures(r),1)
 assert.deepEqual(events[0],[move,{document_id:77,deltaX:8}])
 assert.equal(events[1][1],77)
 assert.equal(existsSync(events[1][2]),false)
 assert.deepEqual(r.structuredContent,result.structuredContent)
})
test('failed preview never repeats the edit or marks it failed',async()=>{
 const {call,events}=fake({preview:async()=>{throw Error('different_tab')}})
 const r=await call(move,{document_id:3})
 assert.equal(events.length,2)
 assert.ok(!r.isError)
 assert.match(r.content.at(-1).text,/Do not repeat/)
})
test('failed edit, queries and disabled feedback do not capture',async()=>{
 const {call,events}=fake({edit:()=>({isError:true,content:[]})})
 await call(move,{document_id:1});await call(read,{});await call(move,{document_id:1,feedback:'off'})
 assert.equal(events.length,3)
})
test('compare never crosses documents or a close',async()=>{
 const {call}=fake()
 const view=(id)=>call(inspect,{document_id:id,compare:true})
 assert.equal(pictures(await view(2)),1)
 assert.equal(pictures(await view(2)),2)
 assert.equal(pictures(await view(3)),1)
 await call('photoshop_close_document',{document_id:3})
 assert.equal(pictures(await view(3)),1)
})
test('parallel requests keep edit and frame together',async()=>{
 const {call,events}=fake({preview:()=>new Promise(r=>setTimeout(r,10))})
 await Promise.all([1,2,3].map(id=>call(move,{document_id:id})))
 assert.deepEqual(events.map(([k,v])=>k=='preview'?v:v.document_id),[1,1,2,2,3,3])
})
test('reject invalid options before mutation',async()=>{
 const {call,events}=fake()
 for(const focus_rect of [[0,0,0,1],[-1,0,1,1],[3,5,10000,10000],['1',2,3,4]])assert.ok((await call(move,{focus_rect})).isError)
 assert.equal(events.length,0)
 assert.throws(()=>captureJSX({id:'1;alert()'},{},'/tmp'))
})
test('JSX keeps the original return value and detects pre-existing tab switches',async()=>{
 await withScratch(async dir=>{
  const a={id:33},b={id:45},app={activeDocument:a,documents:[a,b]}
  const ctx={app,File:function(path){return {open:()=>true,write:t=>writeFileSync(path,t),close(){}}}}
  const code=observeScript('existing={};app.activeDocument=app.documents[1];return 27;',dir,true)
  assert.equal(vm.runInNewContext('(function(){'+code+'})()',ctx),27)
  assert.equal((await readStamp(dir)).status,'detached')
 })
})

test('nonfinite layer bounds never become a crop or a reported rectangle',()=>{
 const px=n=>({as:()=>n})
 const src={id:3,width:px(300),height:px(200),activeLayer:{bounds:[px(NaN),px(0),px(200),px(Infinity)]}}
 const code=captureJSX({id:3},{feedback:'overview'},'/tmp')
 const result=vm.runInNewContext('(function(){'+code+'})()',{app:{activeDocument:src,documents:[src]}})
 assert.equal(result.layerBounds,undefined)
 assert.equal(result.layerOverflowPx,undefined)
})
