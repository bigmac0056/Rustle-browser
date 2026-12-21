const service = new Module.BlockingService({cacheSize:0});
const parts = {};
function allocate(name, length) {
  const block = new Module.AlignedMemory(length, name === 'model' ? 256 : 64);
  parts[name] = block;
  return block.getByteArrayView();
}
function load() {
  const vocabs = new Module.AlignedMemoryList();
  for (const key of ['vocab','srcvocab','trgvocab']) if (parts[key]) vocabs.push_back(parts[key]);
  const config = `beam-size: 1
normalize: 1.0
word-penalty: 0
cpu-threads: 0
gemm-precision: int8shiftAlphaAll
skip-cost: true
alignment: soft
quiet: true
quiet-translation: true
max-length-break: 128
mini-batch-words: 512
workspace: 32
max-length-factor: 2.0`;
  globalThis.translator = new Module.TranslationModel(config, parts.model, parts.lex, vocabs, null);
}
function translate(rows) {
  const out = [];
  for (let start=0;start<rows.length;start+=16) {
    const input = new Module.VectorString();
    const options = new Module.VectorResponseOptions();
    for (const row of rows.slice(start,start+16)) {
      input.push_back(row);
      options.push_back({alignment:false, html:false, qualityScores:false});
    }
    const results = service.translate(translator,input,options);
    for (let i=0;i<input.size();i++) {
      const item = results.get(i);
      out.push(item.getTranslatedText());
      item.delete();
    }
    results.delete();
    options.delete();
    input.delete();
  }
  return JSON.stringify(out);
}
