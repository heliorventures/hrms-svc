import test from 'node:test';import assert from 'node:assert/strict';
const m=await import('../src/metadata-pool.mjs').catch(error=>{if(error.code!=='ERR_MODULE_NOT_FOUND')throw error;return {};});
test('metadata pool limit honors the exact generated override instead of a hidden per-process constant',()=>{
 assert.equal(typeof m.metadataPoolLimit,'function','metadata pool maxima are not configurable');assert.equal(m.metadataPoolLimit({},4),4);assert.equal(m.metadataPoolLimit({},2),2);assert.equal(m.metadataPoolLimit({ORGANIZATION_METADATA_DB_POOL_MAX:'1'},4),1);
});
test('invalid pool limits fail configuration rather than creating an unbudgeted pool',()=>{
 assert.equal(typeof m.metadataPoolLimit,'function');for(const value of ['','0','17','2.5',' 2','-1','false'])assert.throws(()=>m.metadataPoolLimit({ORGANIZATION_METADATA_DB_POOL_MAX:value},4),/INVALID_METADATA_DB_POOL_MAX/);
});
