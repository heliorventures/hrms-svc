// Native metadata/trigger acceptance only; this does not simulate payroll financial posting.
const fs = require('node:fs');
const path = require('node:path');
const { spawn, spawnSync } = require('node:child_process');
const assert = require('node:assert/strict');

const manifestPath = process.argv[2];
assert.ok(manifestPath, 'pass the root-owned local fixture manifest');
const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8').replace(/^\uFEFF/, ''));
const root = path.resolve(manifest.root);
assert.equal(manifest.kind, 'owned-local-controls-fixture-v1');
assert.match(root.replaceAll('\\', '/'), /^D:\/work\/heliorventures\/\.codex-tmp\/controls-fixture-[a-f0-9]{32}$/i);
assert.equal(path.dirname(path.resolve(manifestPath)), root);
assert.equal(manifest.host, '127.0.0.1');
assert.equal(manifest.user, 'controls_fixture');
assert.ok(Number.isInteger(manifest.port) && manifest.port > 1024 && manifest.port < 65536);
const database = manifest.databases.payroll;
assert.match(database, /^hrms_controls_payroll_[a-f0-9]{12}$/);
const psql = 'C:/Program Files/PostgreSQL/17/bin/psql.exe';
function execute(sql) {
  return spawnSync(psql, ['-X', '-w', '-v', 'ON_ERROR_STOP=1', '-h', manifest.host, '-p', String(manifest.port), '-U', manifest.user, '-d', database, '-At'], { input: sql, encoding: 'utf8', windowsHide: true });
}
function success(sql) {
  const result = execute(sql);
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  return result.stdout.trim();
}
assert.equal(success("SELECT current_database()||'|'||current_user||'|'||host(inet_server_addr())||'|'||inet_server_port();"), `${database}|${manifest.user}|127.0.0.1|${manifest.port}`);
const schema = `payroll_review_owned_${Date.now()}`;
assert.match(schema, /^payroll_review_owned_\d+$/);
const scoped = (sql) => `SET search_path=${schema};\n${sql}`;
const tenant = '00000000-0000-0000-0000-000000000100';
const cycle = '00000000-0000-0000-0000-000000000200';
const maker = '00000000-0000-0000-0000-000000000001';
const checker = '00000000-0000-0000-0000-000000000002';
success(`CREATE SCHEMA ${schema};` + scoped(`
CREATE TABLE "user"(tenant_id uuid,id uuid,PRIMARY KEY(tenant_id,id));
CREATE TABLE payroll_cycle(tenant_id uuid,id uuid,status text DEFAULT 'DRAFT',PRIMARY KEY(tenant_id,id));
CREATE TABLE payroll_draft_calculation(tenant_id uuid,cycle_id uuid,revision integer,fingerprint text,snapshot jsonb,calculated_by uuid,calculated_by_principal_id uuid,PRIMARY KEY(tenant_id,cycle_id));
INSERT INTO "user" VALUES('${tenant}','${maker}'),('${tenant}','${checker}');
INSERT INTO payroll_cycle(tenant_id,id) VALUES('${tenant}','${cycle}');
INSERT INTO payroll_draft_calculation VALUES('${tenant}','${cycle}',1,repeat('a',64),'{}','${maker}',NULL);`));
const migration = fs.readFileSync(path.resolve(__dirname, '../../hrms-database/changelog/migrations/0147_payroll_review_settlement/payroll_review_settlement.xml'), 'utf8');
const sql = migration.match(/<!\[CDATA\[([^]*?)\]\]>/)[1].replaceAll('${schema}', schema);
success(scoped(sql));
success(scoped(`INSERT INTO payroll_review_state(tenant_id,cycle_id,revision,fingerprint,register_fingerprint,status,prepared_by,submitted_by,policy_revision,single_operator,reason,acknowledgement) VALUES('${tenant}','${cycle}',1,repeat('a',64),repeat('b',64),'SUBMITTED','${maker}','${maker}',0,false,'reviewed muster','{"provisional_tax_employees":[]}');`));
function denied(sql, expected) {
  const result = execute(scoped(`BEGIN;${sql};ROLLBACK;`));
  assert.notEqual(result.status, 0, 'write unexpectedly succeeded');
  assert.match(result.stderr, expected);
}
denied(`UPDATE payroll_draft_calculation SET revision=2`, /submitted payroll revision is locked/);
denied(`UPDATE payroll_review_state SET fingerprint=repeat('c',64)`, /snapshot is immutable/);
denied(`UPDATE payroll_review_state SET status='GENERATED',approved_by='${checker}'`, /invalid payroll review transition/);
denied(`UPDATE payroll_review_state SET status='APPROVED_LOCKED',approved_by='${maker}'`, /check constraint/);
success(scoped(`UPDATE payroll_review_state SET status='APPROVED_LOCKED',approved_by='${checker}'; INSERT INTO payroll_review_event(id,tenant_id,cycle_id,revision,status,actor_id,snapshot) VALUES('00000000-0000-0000-0000-000000000300','${tenant}','${cycle}',1,'APPROVED_LOCKED','${checker}','{}');`));
denied(`UPDATE payroll_review_event SET snapshot='{"changed":true}'`, /events are immutable/);
denied(`DELETE FROM payroll_review_event`, /events are immutable/);
denied(`UPDATE payroll_review_state SET approved_by='${maker}',status='GENERATED'`, /identity is immutable/);
success(scoped(`UPDATE payroll_review_state SET status='GENERATED';`));
denied(`UPDATE payroll_review_state SET status='REJECTED'`, /invalid payroll review transition/);
denied(`DELETE FROM payroll_review_state`, /cannot be deleted/);
success(scoped(`INSERT INTO payroll_review_policy(tenant_id,revision,allow_single_operator,reason,updated_by) VALUES('${tenant}',1,true,'audited single operator','${maker}');`));
denied(`UPDATE payroll_review_policy SET allow_single_operator=false`, /events are immutable/);
const concurrentCycle = '00000000-0000-0000-0000-000000000201';
success(scoped(`INSERT INTO payroll_cycle(tenant_id,id) VALUES('${tenant}','${concurrentCycle}'); INSERT INTO payroll_review_state(tenant_id,cycle_id,revision,fingerprint,register_fingerprint,status,prepared_by,submitted_by,policy_revision,single_operator,reason,acknowledgement) VALUES('${tenant}','${concurrentCycle}',1,repeat('a',64),repeat('b',64),'SUBMITTED','${maker}','${maker}',0,false,'concurrent approval','{"provisional_tax_employees":[]}');`));
function decide() {
  return new Promise((resolve, reject) => {
    const child = spawn(psql, ['-X', '-w', '-q', '-v', 'ON_ERROR_STOP=1', '-h', manifest.host, '-p', String(manifest.port), '-U', manifest.user, '-d', database, '-At'], { windowsHide: true });
    let stdout = '', stderr = '';
    child.stdout.on('data', chunk => { stdout += chunk; });
    child.stderr.on('data', chunk => { stderr += chunk; });
    child.on('error', reject);
    child.on('close', code => code === 0 ? resolve(Number(stdout.trim())) : reject(new Error(stderr)));
    child.stdin.end(scoped(`BEGIN; WITH changed AS (UPDATE payroll_review_state SET status='APPROVED_LOCKED',approved_by='${checker}' WHERE tenant_id='${tenant}' AND cycle_id='${concurrentCycle}' AND revision=1 AND status='SUBMITTED' RETURNING 1) SELECT count(*) FROM changed; COMMIT;`));
  });
}
Promise.all([decide(), decide()]).then(counts => {
  assert.deepEqual(counts.sort(), [0, 1], 'concurrent decisions must update the reviewed revision once');
  console.log('Payroll review native checks passed: submitted draft lock, exact evidence, state transitions, maker/checker constraint, immutable event/policy, consumed approval, concurrent decision once.');
  console.log(`Owned fixture retained: ${schema}`);
}).catch(error => { console.error(error.message); process.exitCode = 1; });
