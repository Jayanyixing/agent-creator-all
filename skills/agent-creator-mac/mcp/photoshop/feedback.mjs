import {withScratch, observeScript, readStamp, validate, capture, ACTIVE_ID} from './camera.mjs'

const SCRIPT='photoshop_execute_script', INSPECT='photoshop_inspect_canvas'
const visible = new Set(`create_text_layer fill_layer fill_gradient delete_layer resize_image crop_document
place_image replace_smart_object_contents fit_layer_to_document scale_layer move_layer rotate_layer
set_layer_opacity set_layer_blend_mode set_layer_visibility duplicate_layer auto_contrast auto_levels
desaturate invert update_text_content create_layer_mask delete_layer_mask content_aware_fill
create_clipping_mask release_clipping_mask play_action execute_script undo redo move_layer_to_position
move_layer_to_top move_layer_to_bottom move_layer_up move_layer_down generative_fill generative_remove
generative_expand sky_replacement create_artboard recipe_enhance_portrait recipe_apply_color_grade
recipe_frequency_separation recipe_gradient_fade recipe_sky_blend recipe_dodge_burn recipe_remove_distraction
recipe_sticker_outline`.split(/\s+/).map(k=>'photoshop_'+k))
const isVisual = name => visible.has(name) || /^photoshop_(apply_|adjust_|set_text_)/.test(name)
const message = text => ({type:'text',text})
const error = text => ({isError:true,content:[message(text)]})
const hint = [
  'Inspect each returned image before the next visual edit. In functions.exec, forward every image block with image(block) and text blocks with text(block.text). Do not print image bytes.',
  'Keep the target tab open and active. Split long JSX by visual decision. For boards, compare the first composition to the reference, then inspect each region, fix deviations and inspect again before continuing.',
  'Use photoshop_inspect_canvas for 1:1 checks of labels and linework. Layer bounds and overflow are left, top, right, bottom. If a frame fails, inspect separately without repeating the edit.'
].join(' ')
const modes = ['auto','overview','detail','both']
const controls = {
  feedback:{type:'string',enum:[...modes,'off'],description:'Default auto returns overview and a 1:1 crop for small layers. Use off for nonvisual work only.'},
  focus_rect:{type:'array',items:{type:'integer',minimum:0},minItems:4,maxItems:4, description:'Optional native crop [x,y,width,height] in canvas px, max 1536 per side.'},
  compare:{type:'boolean', description:'Also show previous same-size overview if cached for this document.'}
}
const inspectTool={
  name:INSPECT,description:'Inspect the active document without editing it. Require its positive ID. Request detail with focus_rect for labels or linework. Both returns overview and a native crop. '+hint,
  annotations:{readOnlyHint:true,destructiveHint:false,idempotentHint:true,openWorldHint:false},
  inputSchema:{type:'object',additionalProperties:false,required:['document_id'],properties:{
    document_id:{type:'integer',minimum:1,description:'Must already be the active Photoshop document.'},
    ...controls,feedback:{...controls.feedback,enum:modes}
  }}
}

// One previous overview only, keyed by document, never persisted or shared between server processes.
function frameRenderer() {
  let last
  return (frame,compare) => {
    if (!frame) {last=undefined;return}
    const {info,overview,detail}=frame
    const parts=[]
    const key=[info.id,info.width,info.height].join('/')
    if (compare && overview && last?.key===key) parts.push(message('Previous overview'),last.image)
    if (overview) last={key,image:overview}
    const meta={...info,previousShown:parts.length>0}
    parts.push(message('Canvas feedback '+JSON.stringify(meta)))
    if (overview) parts.push(message('Current overview'),overview)
    if (detail) parts.push(message('Current 1:1 crop [x,y,w,h] '+JSON.stringify(info.rect)),detail)
    return parts
  }
}

// The upstream executor serializes individual Apple events. Serialize the whole edit/preview pair too.
export function attach(registry, run, snapshot=capture) {
  const execute=registry.execute.bind(registry), render=frameRenderer()
  const enabled=new Set()
  for (const t of registry.list()) {
    if (!isVisual(t.name) || t.annotations?.readOnlyHint) continue
    enabled.add(t.name)
    t.inputSchema={...t.inputSchema,properties:{...t.inputSchema.properties,...controls}}
    t.description+=(t.name===SCRIPT?'\n'+hint:'\nReturns visual feedback. Inspect returned image blocks before continuing.')
  }
  registry.register(INSPECT,{tool:inspectTool,handler:async args=> {
    try {
      const options=validate(args)
      if(options.feedback==='off') throw new Error('Inspection needs a visible frame')
      const frame=await withScratch(dir=>snapshot(run,{id:args.document_id},options,dir))
      return {content:render(frame,options.compare),structuredContent:frame.info}
    } catch(e) {return error('Cannot inspect the requested canvas: '+e.message)}
  }})

  async function dispatch(name,args={}) {
    if (name==='photoshop_close_document') render(null)
    if (!enabled.has(name)) return execute(name,args)
    let options
    try {options=validate(args)} catch(e) {return error('Edit not run: '+e.message)}
    const {feedback,focus_rect,compare,...original}=args
    if (feedback==='off') {render(null); return execute(name,original)}
    return withScratch(async dir=>{
      const input={...original}
      const scripted=name===SCRIPT
      if(scripted) {
        if(typeof input.code!=='string') return error('Edit not run: missing JSX code')
        input.code=observeScript(input.code,dir,options.feedback==='auto'&&!focus_rect&&!compare)
      } else if (!input.document_id) {
        // Resolve the intended document BEFORE editing. Do not fall through to a later active tab.
        try {input.document_id=Number(await run(ACTIVE_ID))}
        catch(e){return error('Edit not run: cannot pin target. '+e.message)}
        if (!Number.isSafeInteger(input.document_id)||input.document_id<=0) return error('Edit not run: no active document')
      }
      const result=await execute(name,input)
      if (result.isError) return result
      const note = text=>({...result,content:[...result.content,message(text)]})
      try {
        const target=scripted ? await readStamp(dir) : {id:input.document_id}
        if (target.status==='unchanged') return result
        if (target.status==='detached') {
          render(null)
          return note('Script finished without a confirmed active target. No image captured. Keep the edited tab open for inspection. Do not replay the script.')
        }
        const frame=await snapshot(run,target,options,dir)
        return {...result,content:[...result.content,...render(frame,compare)]}
      } catch(e) {
        return note('Edit completed. Preview unavailable: '+String(e.message).slice(0,200)+'. Do not repeat the edit. Check the target ID and use photoshop_inspect_canvas.')
      }
    })
  }
  let tail=Promise.resolve()
  registry.execute=(name,args)=>{
    const enqueued=Date.now()
    const task=tail.then(()=>Date.now()-enqueued>30000 ? error('Canvas queue busy. This request did not run. Check the current document state.') : dispatch(name,args))
    tail=task.then(()=>undefined,()=>undefined)
    return task
  }
  return {enabled:enabled.size, hint}
}
