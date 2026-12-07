// The deployment's explicit maximum is the same value used in host admission.
export function metadataPoolLimit(env=process.env,fallback=4){
 const raw=env.ORGANIZATION_METADATA_DB_POOL_MAX??String(fallback);
 if(typeof raw!=='string'||!/^[1-9][0-9]?$/.test(raw)||Number(raw)>16)throw Error('INVALID_METADATA_DB_POOL_MAX');
 return Number(raw);
}
