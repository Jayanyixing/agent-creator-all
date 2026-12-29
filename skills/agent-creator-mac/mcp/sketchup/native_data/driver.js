// Pure calculation adapter. The host supplies only JSON; this context has
// no Node, browser, filesystem, process, or socket bindings.
const VERSION = "1.10.0";
const SketchUpError = Error;
const text = value => value;
let previousCSV, previewImage, filesToWrite, nextStep, resume;
function call(cmd, params) {
  return new Promise(resolve => {
    nextStep = {cmd, params};
    resume = resolve;
  });
}
const operations = {
  check_model, check_design, furnish_room, interior_takeoff,
  plan_symbols: pieceSymbols,
  elevation_symbols({look, ...args}) {
    return pieceSymbols({z_top:2500, ...args, look:typeof look === "number" ? look : LOOK[look]});
  }
};
function start({name,args,csv}) {
  previousCSV = csv;
  filesToWrite = {};
  previewImage = null;
  nextStep = null;
  operations[name](args).then(result => {
    nextStep = {result, files:filesToWrite};
    if (previewImage) nextStep.preview = [previewImage.width, previewImage.height];
    previousCSV = null;
  }).catch(error => {nextStep = {error:String(error.message || error)};});
}
function advance(result) {
  const send = resume;
  resume = null;
  nextStep = null;
  send(result);
}
