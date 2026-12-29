// A private folder belongs to one request. Never trust a path returned by a document.
import {mkdtemp, readFile, rm, stat} from 'node:fs/promises'
import {join} from 'node:path'
import {tmpdir} from 'node:os'

export async function withScratch(callback) {
  const dir = await mkdtemp(join(tmpdir(), 'psframe-'))
  try { return await callback(dir) }
  finally { await rm(dir, {recursive:true,force:true}).catch(() => {}) }
}

const history = `function revision() {
  try {
    var ref = new ActionReference(), s = stringIDToTypeID;
    ref.putEnumerated(s("historyState"),s("ordinal"),s("targetEnum"));
    return executeActionGet(ref).getInteger(s("ID"));
  } catch (e) { return -1; }
}`

// Run the user's code once, keep its return value, and record only numeric IDs.
// This runs in one JSX call, so a newly created canvas is distinguishable from a previously open tab.
export function observeScript(code, dir, automatic) {
  return `return (function (runUserScript) {
    ${history}
    var first = 0, oldRevision = -1, existing = {}, tracked = false;
    try {
      for (var i = 0; i < app.documents.length; i++) existing[app.documents[i].id] = true;
      if (app.documents.length) { first = app.activeDocument.id; oldRevision = revision(); }
      tracked = true;
    } catch (e) {}
    var answer = runUserScript();
    try {
      var id = app.documents.length ? app.activeDocument.id : 0, rev = id ? revision() : -1;
      var status = !tracked || !id || (id !== first && existing[id]) ? 'detached' :
        (${automatic} && id === first && rev >= 0 && rev === oldRevision ? 'unchanged' : 'ready');
      var rec = new File(${JSON.stringify(join(dir,'stamp'))});
      if (rec.open("w")) { rec.write(status + ":" + id + ":" + rev); rec.close(); }
    } catch (e) {}
    return answer;
  })(function () {
${code}
  });`
}

export async function readStamp(dir) {
  const stamp = await readFile(join(dir,'stamp'),'utf8')
  const match = /^(detached|unchanged|ready):(\d+):(-?\d+)$/.exec(stamp.trim())
  if (!match) throw new Error('Canvas identity unavailable')
  return {status:match[1], id:Number(match[2]), rev:Number(match[3])}
}

export function validate({feedback='auto',focus_rect,compare=false}={}) {
  if (!['auto','overview','detail','both','off'].includes(feedback)) throw new Error('Invalid feedback mode')
  if (focus_rect !== undefined && (!Array.isArray(focus_rect) || focus_rect.length!==4 ||
      !focus_rect.every(n=>Number.isSafeInteger(n) && n>=0 && n<=300000) ||
      focus_rect.slice(2).some(n=>n<1 || n>1536))) throw new Error('focus_rect must be [x,y,width,height] in canvas px. Width and height must be 1–1536.')
  if (typeof compare!=='boolean') throw new Error('compare must be a boolean')
  return {feedback,focus_rect,compare}
}

export const ACTIVE_ID = 'return app.documents.length ? app.activeDocument.id : 0;'

// Work only on a temporary composite. Neither undo, save nor crop touches the real PSD.
export function captureJSX({id,rev=-1}, opts, dir) {
  if (!Number.isSafeInteger(id) || id<=0 || !Number.isSafeInteger(rev)) throw new Error('Missing document ID')
  const {feedback, focus_rect}=validate(opts)
  return `${history}
    if (!app.documents.length || app.activeDocument.id !== ${id}) return {skip:'different_tab'};
    var src=app.activeDocument, now=revision();
    if (${rev} >= 0 && now !== ${rev}) return {skip:'newer_edit'};
    var w=Math.round(src.width.as("px")), h=Math.round(src.height.as("px"));
    if (!isFinite(w) || !isFinite(h) || w<=0 || h<=0) return {skip:'invalid_canvas'};
    var mode=${JSON.stringify(feedback)}, box=${JSON.stringify(focus_rect??null)}, b=null;
    var scale=Math.min(1, 1536/Math.max(w,h)), ow=Math.max(1,Math.round(w*scale)), oh=Math.max(1,Math.round(h*scale));
    try {
      var a=src.activeLayer.bounds;
      b=[Math.floor(a[0].as('px')),Math.floor(a[1].as('px')),Math.ceil(a[2].as('px')),Math.ceil(a[3].as('px'))];
      if (!isFinite(b[0]) || !isFinite(b[1]) || !isFinite(b[2]) || !isFinite(b[3]) || b[2]<=b[0] || b[3]<=b[1] || b[2]<=0 || b[3]<=0 || b[0]>=w || b[1]>=h) b=null;
    } catch(e) {}
    if (!box && (mode==='detail' || mode==='both' || (mode==='auto' && scale<0.8 && b && (b[2]-b[0])*(b[3]-b[1])<w*h*0.32))) {
      var cx=b?(b[0]+b[2])/2:w/2, cy=b?(b[1]+b[3])/2:h/2;
      var bw=Math.min(w,b?Math.min(1152,Math.max(640,b[2]-b[0]+192)):1024);
      var bh=Math.min(h,b?Math.min(960,Math.max(384,b[3]-b[1]+160)):768);
      box=[Math.max(0,Math.min(w-bw,Math.round(cx-bw/2))), Math.max(0,Math.min(h-bh,Math.round(cy-bh/2))),bw,bh];
    }
    var out={id:src.id,width:w,height:h,revision:now,overview:false,detail:false,ow:ow,oh:oh};
    if (b) {
      out.layerBounds=b;
      if (b[0]<0 || b[1]<0 || b[2]>w || b[3]>h)
        out.layerOverflowPx=[Math.max(0,-b[0]),Math.max(0,-b[1]),Math.max(0,b[2]-w),Math.max(0,b[3]-h)];
    }
    if (box) {
      box[2]=Math.min(w-box[0],box[2]); box[3]=Math.min(h-box[1],box[3]);
      if(box[2]<=0 || box[3]<=0){out.detailError="outside_canvas";box=null;}
    }
    function exportCopy(detail) {
      var copy=null;
      try {
        copy=src.duplicate('__MCP_review__',true);
        if (copy.id===src.id) throw new Error('copy_failed');
        if (detail) {
          copy.crop([UnitValue(box[0],'px'),UnitValue(box[1],'px'),UnitValue(box[0]+box[2],'px'),UnitValue(box[1]+box[3],'px')]);
        } else if (scale<1) {
          copy.resizeImage(UnitValue(ow,'px'),UnitValue(oh,'px'),null,ResampleMethod.BICUBIC);
        }
        if (copy.mode!==DocumentMode.RGB) copy.changeMode(ChangeMode.RGB);
        if (copy.bitsPerChannel!==BitsPerChannelType.EIGHT) copy.bitsPerChannel=BitsPerChannelType.EIGHT;
        if (detail) {
          var png=new PNGSaveOptions(); png.interlaced=false; png.compression=2;
          copy.saveAs(new File(${JSON.stringify(join(dir,'detail.png'))}),png,true,Extension.LOWERCASE);
          out.detail=true;out.rect=box;
        } else {
          var jpg=new JPEGSaveOptions(); jpg.quality=9; jpg.embedColorProfile=true;
          copy.saveAs(new File(${JSON.stringify(join(dir,'view.jpg'))}),jpg,true,Extension.LOWERCASE);
          out.overview=true;
        }
      } finally {
        if (copy && copy.id!==src.id) copy.close(SaveOptions.DONOTSAVECHANGES);
      }
    }
    if(mode!=='detail') {try{exportCopy(false);}catch(e){out.overviewError=String(e.message).slice(0,140);}}
    if(box && app.documents.length && app.activeDocument.id===src.id) {
      try{exportCopy(true);}catch(e){out.detailError=String(e.message).slice(0,140);}
    }
    return out;`
}

async function readImage(dir,filename,mimeType) {
  const path=join(dir,filename)
  const size=(await stat(path)).size
  if (size<16 || size>4*1024*1024) throw new Error('Frame outside byte budget. Request a smaller region.')
  const bytes=await readFile(path)
  if (mimeType==='image/png' ? bytes.readUInt32BE(0)!==0x89504e47 : (bytes.readUInt16BE(0)!==0xffd8 || bytes.readUInt16BE(bytes.length-2)!==0xffd9)) throw new Error('Invalid preview data')
  return {type:'image',mimeType,data:bytes.toString('base64')}
}

export async function capture(run, target, opts, dir) {
  const info=await run(captureJSX(target,opts,dir))
  if (info?.skip) throw new Error(info.skip)
  if (info?.id!==target.id) throw new Error('Unverified document')
  const frame={info}
  if (info.overview) frame.overview=await readImage(dir,'view.jpg','image/jpeg')
  if (info.detail) {
    try {frame.detail=await readImage(dir,'detail.png','image/png')}
    catch(e) {info.detailError=e.message;info.detail=false}
  }
  if (!frame.overview && !frame.detail) throw new Error(info.detailError||info.overviewError||'No frame available')
  return frame
}
