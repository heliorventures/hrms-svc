// Genuine RS256 HTTP acceptance against two exact, actual-Liquibase owned schemas.
// Requires already-built examples/services; never compiles, loads .env or creates a database.
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { createHash, createSign, generateKeyPairSync, randomUUID } = require('node:crypto');
const fs = require('node:fs');
const net = require('node:net');
const path = require('node:path');
const { Client } = require('../../hrms-database/node_modules/pg');
const workspace = path.resolve(__dirname, '../..');
const receiptPath = fs.realpathSync(process.argv[2] || 'EXPLICIT_OWNED_RECEIPT_REQUIRED');
const read = file => JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
const receipt = read(receiptPath), manifest = read(receipt.sourceManifest);
assert.equal(receipt.kind, 'owned-organization-payroll-workflow-v1');
assert.equal(manifest.kind, 'owned-local-controls-fixture-v1');
assert.equal(manifest.host, '127.0.0.1'); assert.equal(manifest.user, 'controls_fixture');
const ownedRoot = fs.realpathSync(manifest.root);
assert.equal(path.dirname(ownedRoot), path.join(workspace, '.codex-tmp'));
assert.equal(path.basename(ownedRoot), `controls-fixture-${manifest.fixtureId}`);
assert.match(manifest.fixtureId, /^[a-f0-9]{32}$/);
assert.equal(path.dirname(path.dirname(receiptPath)), ownedRoot);
const source = read(receipt.sourceReceipt), target = read(receipt.targetReceipt);
for (const [part, domain, kind, schemaPrefix, rolePrefix, file] of [
  [source, 'migration', 'owned-organization-payable-fixture-v1', 'controls_chain_', 'org_payable_native_', receipt.sourceReceipt],
  [target, 'payroll', 'owned-financial-command-fixture-v1', 'financial_chain_', 'financial_native_', receipt.targetReceipt],
]) {
  assert.equal(part.kind, kind); assert.equal(part.domain, domain);
  assert.equal(part.database, manifest.databases[domain]);
  assert.equal(part.database, `hrms_controls_${domain}_${manifest.fixtureId.slice(0, 12)}`);
  assert.match(part.schema, new RegExp(`^${schemaPrefix}[0-9]{10,25}$`));
  assert.equal(fs.realpathSync(part.sourceManifest), fs.realpathSync(receipt.sourceManifest));
  assert.equal(path.dirname(path.dirname(fs.realpathSync(file))), ownedRoot);
  const suffix = path.basename(path.dirname(file)).replace(/^(financial-)?fullchain-/, '');
  assert.match(suffix, /^[a-f0-9]{32}$/); assert.equal(part.runtimeRole, rolePrefix + suffix.slice(0, 16));
}
assert.notEqual(source.tenant, target.tenant); assert.notEqual(source.database, target.database);
assert.equal(source.principal, target.checker); assert.notEqual(receipt.checkerPrincipal, source.principal);
const temp = path.join(path.dirname(receiptPath), `signed-workflow-${randomUUID().replaceAll('-', '')}`);
fs.mkdirSync(temp);
const children = [], clients = [];
function key(label) {
  const { privateKey, publicKey } = generateKeyPairSync('rsa', { modulusLength: 2048 });
  const privateFile = path.join(temp, `${label}.private.pem`), publicFile = path.join(temp, `${label}.public.pem`);
  fs.writeFileSync(privateFile, privateKey.export({ type: 'pkcs8', format: 'pem' }), { mode: 0o600 });
  fs.writeFileSync(publicFile, publicKey.export({ type: 'spki', format: 'pem' }), { mode: 0o600 });
  return { kid: `owned-${label}`, privateFile, publicFile, privateKey };
}
async function freePort() {
  const s = net.createServer(); await new Promise((yes, no) => s.listen(0, '127.0.0.1', yes).once('error', no));
  const p = s.address().port; await new Promise(yes => s.close(yes)); return p;
}
function environment(extra) {
  const base = {};
  for (const [name, value] of Object.entries(process.env)) if (/^(PATH|SYSTEMROOT|WINDIR|SYSTEMDRIVE|TEMP|TMP|USERPROFILE|APPDATA|LOCALAPPDATA|PROGRAMDATA|PROGRAMFILES|PROGRAMFILES\(X86\))$/i.test(name)) base[name] = value;
  return { ...base, RUST_LOG: 'warn', KABIPAY_LOG_FORMAT: 'json', ...extra };
}
function start(binary, env, label) {
  assert(fs.existsSync(binary), `${label} requires queued, prebuilt binary: ${binary}`);
  const log = fs.createWriteStream(path.join(temp, `${label}.log`), { flags: 'a' });
  const child = spawn(binary, [], { cwd: path.join(workspace, 'hrms-svc'), env: environment(env), windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
  child.stdout.pipe(log); child.stderr.pipe(log);
  console.log(`SERVICE ${label} pid=${child.pid}`);
  children.push({ child, label }); return child;
}
async function ready(url, label) {
  for (let i = 0; i < 100; i++) {
    assert(!children.some(p => p.label === label && p.child.exitCode !== null), `${label} exited; inspect retained log`);
    try { if ((await fetch(url, { signal: AbortSignal.timeout(500) })).ok) return; } catch { /* bounded startup */ }
    await new Promise(yes => setTimeout(yes, 150));
  }
  throw Error(`${label} did not become ready; inspect retained log`);
}
async function connect(part) {
  const db = new Client({ connectionString: `postgres://controls_fixture@127.0.0.1:${manifest.port}/${part.database}?sslmode=disable`, options: `-c search_path=${part.schema},public` });
  await db.connect(); clients.push(db);
  const live = (await db.query('SELECT current_database() AS db,current_user AS actor,current_schema() AS schema,host(inet_server_addr()) AS host,inet_server_port() AS port')).rows[0];
  assert.deepEqual(live, { db: part.database, actor: 'controls_fixture', schema: part.schema, host: '127.0.0.1', port: manifest.port });
  const settings = (await db.query('SELECT tenant_id FROM tenant_email_settings LIMIT 2')).rows;
  assert.equal(settings.length, 1); assert.equal(settings[0].tenant_id, part.tenant);
  const chain = (await db.query('SELECT jsonb_agg(jsonb_build_array(id,author,filename,md5sum,exectype) ORDER BY orderexecuted,id,author,filename) AS chain FROM databasechangelog')).rows[0].chain;
  const digest = createHash('sha256').update(JSON.stringify(chain)).digest('hex');
  assert.equal(digest, part.tenant === source.tenant ? receipt.sourceMigrationSha256 : receipt.targetMigrationSha256);
  return db;
}
async function jwt(db, part, user, signer, employee = null) {
  const scopes = (await db.query('SELECT p.resource||\':\'||p.action AS permission,s.scope_type FROM user_role ur JOIN role r ON r.id=ur.role_id JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id JOIN permission_scope s ON s.role_id=r.id AND s.tenant_id=r.tenant_id AND s.resource=p.resource AND s.action=p.action WHERE ur.user_id=$1 AND r.tenant_id=$2 AND NOT r.is_deleted', [user, part.tenant])).rows;
  const now = Math.floor(Date.now() / 1000), permission_scopes = Object.fromEntries(scopes.map(r => [r.permission, r.scope_type]));
  const header = { alg: 'RS256', typ: 'hrms-client+jwt', kid: signer.kid };
  const body = { sub: user, tenant_id: part.tenant, iss: 'kabipay-client', aud: 'kabipay-client-api', nbf: now, iat: now, exp: now + 3600, email: 'synthetic@example.invalid', employee_id: employee, must_change_password: false, roles: [], permissions: Object.keys(permission_scopes), permission_scopes, resource_scopes: {} };
  const encode = value => Buffer.from(JSON.stringify(value)).toString('base64url');
  const input = `${encode(header)}.${encode(body)}`;
  return `${input}.${createSign('RSA-SHA256').update(input).end().sign(signer.privateKey).toString('base64url')}`;
}
async function post(url, body, headers = {}, allowError = false) {
  const response = await fetch(url, { method: 'POST', headers: { 'content-type': 'application/json', ...headers }, body: body === undefined ? undefined : JSON.stringify(body), signal: AbortSignal.timeout(90000) });
  const text = await response.text(); let result; try { result = JSON.parse(text); } catch { result = { text }; }
  if (!allowError) assert(response.ok, `HTTP${response.status}: ${JSON.stringify(result)}`);
  return { status: response.status, body: result };
}
function serviceEnv(name, signer, trusted) {
  return { KABIPAY_SERVICE_ID: name, KABIPAY_SERVICE_KEY_ID: signer.kid, KABIPAY_SERVICE_PRIVATE_KEY_FILE: signer.privateFile, KABIPAY_SERVICE_TRUST_KEYS: JSON.stringify(trusted) };
}
const trust = (signer, service, tenants) => ({ kid: signer.kid, service, tenant_ids: tenants, public_key_file: signer.publicFile });
async function main() {
  const sourceDb = await connect(source), db = await connect(target);
  const sourceClient = key('source-client'), targetClient = key('target-client'), orgKey = key('organization-service'), payrollKey = key('payroll-service'), delegation = key('delegation');
  const [sourcePort, targetPort, orgPort, payrollPort] = await Promise.all([freePort(), freePort(), freePort(), freePort()]);
  const sourceBase = `http://127.0.0.1:${sourcePort}`, targetBase = `http://127.0.0.1:${targetPort}`, orgBase = `http://127.0.0.1:${orgPort}`, payrollBase = `http://127.0.0.1:${payrollPort}`;
  const verification = (part, signer) => ({ KABIPAY_CLIENT_JWT_MODE: 'rs256', KABIPAY_CLIENT_JWT_PUBLIC_KEYS: JSON.stringify([{ kid: signer.kid, tenant_ids: [part.tenant], public_key_file: signer.publicFile }]) });
  const common = { KABIPAY_ORGANIZATION_WORKFLOW_FIXTURE: receiptPath };
  const auth = path.join(workspace, 'hrms-svc/target/debug/examples/organization_owned_auth.exe');
  start(auth, { ...common, ...verification(source, sourceClient), KABIPAY_ORGANIZATION_FIXTURE_COMPANY: 'source', KABIPAY_FIXTURE_PORT: String(sourcePort), KABIPAY_SERVICE_TRUST_KEYS: JSON.stringify([trust(orgKey, 'kabipay-organization', [source.tenant, target.tenant])]) }, 'source-auth');
  start(auth, { ...common, ...verification(target, targetClient), KABIPAY_ORGANIZATION_FIXTURE_COMPANY: 'target', KABIPAY_FIXTURE_PORT: String(targetPort), KABIPAY_SERVICE_TRUST_KEYS: JSON.stringify([trust(orgKey, 'kabipay-organization', [source.tenant, target.tenant])]) }, 'target-auth');
  await ready(`${sourceBase}/health`, 'source-auth'); await ready(`${targetBase}/health`, 'target-auth');
  const delegationPublic = JSON.stringify({ [delegation.kid]: delegation.publicFile });
  start(path.join(workspace, 'hrms-svc/target/debug/kabipay-organization.exe'), {
    KABIPAY_ORGANIZATION_PORT: String(orgPort), KABIPAY_ORGANIZATION_DATABASE_URL: `postgres://controls_fixture@127.0.0.1:${manifest.port}/${target.database}?sslmode=disable`,
    KABIPAY_ORGANIZATION_IDENTITY_ENDPOINTS: JSON.stringify({ [source.tenant]: `${sourceBase}/auth/client/organization-identity`, [target.tenant]: `${targetBase}/auth/client/organization-identity` }),
    KABIPAY_ORGANIZATION_EXECUTION_ENABLED: 'true', KABIPAY_ORGANIZATION_RUNTIME_ENDPOINTS: JSON.stringify({ [target.tenant]: { 'kabipay-payroll': `${payrollBase}/internal/organization/command` } }),
    KABIPAY_ORGANIZATION_DELEGATION_KEY_ID: delegation.kid, KABIPAY_ORGANIZATION_DELEGATION_PRIVATE_KEY_FILE: delegation.privateFile,
    KABIPAY_ORGANIZATION_DELEGATION_PUBLIC_KEYS: delegationPublic,
    ...serviceEnv('kabipay-organization', orgKey, [trust(payrollKey, 'kabipay-payroll', [target.tenant])]),
  }, 'organization');
  const payrollEnv = { ...common, ...verification(target, targetClient), KABIPAY_FIXTURE_PORT: String(payrollPort), KABIPAY_ORGANIZATION_POLICY_URL: orgBase,
    KABIPAY_ORGANIZATION_DELEGATION_PUBLIC_KEYS: delegationPublic, ...serviceEnv('kabipay-payroll', payrollKey, [trust(orgKey, 'kabipay-organization', [target.tenant])]) };
  const payrollBinary = path.join(workspace, 'hrms-svc/target/debug/examples/organization_payroll_fixture.exe');
  let payrollChild = start(payrollBinary, payrollEnv, 'payroll');
  await ready(`${orgBase}/healthz`, 'organization'); await ready(`${payrollBase}/health`, 'payroll');
  const makerToken = await jwt(sourceDb, source, source.local_user, sourceClient, source.employee);
  const managerToken = await jwt(db, target, target.manager, targetClient), checkerToken = await jwt(db, target, target.checker, targetClient), employeeToken = await jwt(db, target, target.user, targetClient, target.employee);
  await post(`${payrollBase}/fixture/prepare-financial`, undefined, { authorization: `Bearer ${managerToken}`, 'x-employee-authorization': `Bearer ${employeeToken}` });
  const query = 'mutation($o:UUID!,$m:UUID!,$c:OrganizationCommandInput!){executeOrganizationCommand(organizationId:$o,membershipId:$m,command:$c){commandId status resourceVersion result}}';
  const submitted = new Map();
  async function submit(operation, payload, cycle = receipt.cycle, allowError = false) {
    const version = Number((await db.query("SELECT version FROM organization_resource_version WHERE tenant_id=$1 AND resource_type='payroll_run' AND resource_id=$2", [target.tenant, cycle])).rows[0].version);
    const command = { commandId: randomUUID(), resourceId: cycle, expectedVersion: version, operation, payload };
    const response = await post(`${orgBase}/graphql`, { query, variables: { o: receipt.organization, m: receipt.targetMembership, c: command } }, { authorization: `Bearer ${makerToken}`, 'x-login-company-id': source.tenant }, allowError);
    if (allowError) return response;
    assert(!response.body.errors?.length, JSON.stringify(response.body));
    assert.equal(response.body.data.executeOrganizationCommand.status, 'ACCEPTED', JSON.stringify(response.body));
    submitted.set(command.commandId, { command, outcome: response.body.data.executeOrganizationCommand });
    return command.commandId;
  }
  const job = async id => (await db.query('SELECT state,result,failure_code,authority_reference FROM organization_payroll_job WHERE tenant_id=$1 AND id=$2', [target.tenant, id])).rows[0];
  const runOne = async () => assert.equal((await post(`${payrollBase}/fixture/run-one`)).body.worked, true);
  const denial = result => assert(result.status >= 400 || result.body.errors?.length || result.body.data?.executeOrganizationCommand?.status === 'REJECTED', JSON.stringify(result));
  await db.query("UPDATE kabipay_ops.organization_role_capability SET capability_code='payroll:manage' WHERE role_id=$1 AND capability_code='payroll:prepare'", [receipt.organizationRole]);
  denial(await submit('PAYROLL_DRAFT', { expected_revision: null }, receipt.cycle, true));
  await db.query("UPDATE kabipay_ops.organization_role_capability SET capability_code='payroll:prepare' WHERE role_id=$1 AND capability_code='payroll:manage'", [receipt.organizationRole]);
  const draftJob = await submit('PAYROLL_DRAFT', { expected_revision: null });
  assert.equal((await db.query('SELECT count(*)::int AS n FROM payroll_draft_calculation')).rows[0].n, 0);
  const replay = await post(`${orgBase}/graphql`, { query, variables: { o: receipt.organization, m: receipt.targetMembership, c: submitted.get(draftJob).command } }, { authorization: `Bearer ${makerToken}`, 'x-login-company-id': source.tenant });
  assert(!replay.body.errors?.length, JSON.stringify(replay.body));
  assert.deepEqual(replay.body.data.executeOrganizationCommand, submitted.get(draftJob).outcome);
  assert.equal((await db.query('SELECT count(*)::int AS n FROM organization_payroll_job WHERE id=$1', [draftJob])).rows[0].n, 1);
  const escaped = await post(`${payrollBase}/fixture/escaped-proof`, { job_id: draftJob }, { authorization: `Bearer ${managerToken}` });
  assert.deepEqual(escaped.body, { original_transaction_valid: true, escaped_clone_denied: true });
  // Actual queued input survives process exit; a fresh process obtains fresh signed authority.
  payrollChild.kill(); await new Promise(yes => payrollChild.once('exit', yes));
  children.splice(children.findIndex(x => x.child === payrollChild), 1);
  payrollChild = start(payrollBinary, payrollEnv, 'payroll'); await ready(`${payrollBase}/health`, 'payroll');
  await runOne(); const draft = await job(draftJob); assert.equal(draft.state, 'SUCCEEDED', JSON.stringify(draft));
  assert.equal((await post(`${payrollBase}/fixture/run-one`)).body.worked, false, 'completed job must not replay');
  assert.equal(draft.result.can_finalize, true, JSON.stringify(draft.result));
  const review = (action, token, allowError = false) => post(`${payrollBase}/fixture/review`, { cycle: receipt.cycle, revision: draft.result.revision, fingerprint: draft.result.fingerprint, action, reason: 'Synthetic native independent review', acknowledgement: { provisional_tax_employees: [] } }, { authorization: `Bearer ${token}` }, allowError);
  await review('SUBMIT', managerToken);
  await db.query("UPDATE kabipay_ops.principal_login_link SET principal_id=$2,version=version+1 WHERE id=$1", [receipt.checkerLink, source.principal]);
  denial(await review('APPROVE', checkerToken, true));
  await db.query("UPDATE kabipay_ops.principal_login_link SET principal_id=$2,version=version+1 WHERE id=$1", [receipt.checkerLink, receipt.checkerPrincipal]);
  await db.query("UPDATE kabipay_ops.principal_login_link SET status='REVOKED',version=version+1 WHERE id=$1", [receipt.checkerLink]);
  denial(await review('APPROVE', checkerToken, true));
  await db.query("UPDATE kabipay_ops.principal_login_link SET status='VERIFIED',version=version+1 WHERE id=$1", [receipt.checkerLink]);
  await review('APPROVE', checkerToken);
  const payload = { revision: draft.result.revision, fingerprint: draft.result.fingerprint, acknowledgement: { provisional_tax_employees: [] } };
  await db.query("UPDATE kabipay_ops.principal_login_link SET principal_id=$2,version=version+1 WHERE id=$1", [receipt.checkerLink, source.principal]);
  const staleReviewJob = await submit('PAYROLL_FINALIZE', payload); await runOne();
  assert.equal((await job(staleReviewJob)).state, 'FAILED');
  assert.equal((await db.query('SELECT count(*)::int AS n FROM payslip')).rows[0].n, 0);
  await db.query("UPDATE kabipay_ops.principal_login_link SET principal_id=$2,version=version+1 WHERE id=$1", [receipt.checkerLink, receipt.checkerPrincipal]);
  const finalJob = await submit('PAYROLL_FINALIZE', payload); await runOne(); assert.equal((await job(finalJob)).state, 'SUCCEEDED', JSON.stringify(await job(finalJob)));
  const issued = (await db.query('SELECT processed_by,processed_by_principal_id,status FROM payroll_cycle WHERE id=$1', [receipt.cycle])).rows[0];
  assert.deepEqual(issued, { processed_by: null, processed_by_principal_id: source.principal, status: 'PROCESSED' });
  for (const [table, local, principal, where] of [
    ['payroll_draft_calculation', 'calculated_by', 'calculated_by_principal_id', ''],
    ['employee_liability', 'created_by', 'created_by_principal_id', "AND source_kind='PAYROLL'"],
    ['employee_liability_allocation', 'created_by', 'created_by_principal_id', "AND owner_kind='PAYROLL_DRAFT'"],
    ['employee_salary_prepayment_application', 'actor_id', 'actor_principal_id', ''],
    ['loan_posting', 'actor_id', 'actor_principal_id', "AND source_kind='PAYROLL'"],
  ]) {
    const rows = (await db.query(`SELECT ${local} AS local,${principal} AS principal FROM ${table} WHERE tenant_id=$1 ${where}`, [target.tenant])).rows;
    assert(rows.length, `${table} must contain actual posted financial evidence`);
    for (const row of rows) assert.deepEqual(row, { local: null, principal: source.principal }, table);
  }
  const payableEvents = (await db.query('SELECT e.actor_id,e.actor_principal_id,e.authority_context FROM employee_liability_event e JOIN employee_liability_allocation a ON a.tenant_id=e.tenant_id AND a.id=e.allocation_id WHERE a.tenant_id=$1 AND a.created_by_principal_id=$2', [target.tenant, source.principal])).rows;
  assert(payableEvents.length, 'actual invoker journal events are required');
  for (const event of payableEvents) {
    assert.equal(event.actor_id, null); assert.equal(event.actor_principal_id, source.principal);
    assert.equal(event.authority_context.command_id, finalJob); assert.equal(event.authority_context.capability, 'payroll:generate');
  }
  const events = (await db.query('SELECT event_envelope FROM company_event_outbox WHERE aggregate_type=\'payroll_job\' AND aggregate_id=$1 ORDER BY aggregate_version', [finalJob])).rows.map(r => r.event_envelope);
  assert.deepEqual(events.map(e => e.payload.status), ['QUEUED', 'RUNNING', 'SUCCEEDED']);
  for (const event of events) assert.equal(event.actor.principal_id, source.principal);
  const revoked = await submit('PAYROLL_DRAFT', { expected_revision: null }, receipt.revokedCycle);
  await db.query("UPDATE kabipay_ops.principal SET status='DISABLED',identity_version=identity_version+1 WHERE id=$1", [source.principal]);
  await runOne(); const refused = await job(revoked); assert.equal(refused.state, 'FAILED'); assert.equal(refused.failure_code, 'AUTHORITY_UNAVAILABLE');
  assert.equal((await db.query('SELECT count(*)::int AS n FROM payroll_draft_calculation WHERE cycle_id=$1', [receipt.revokedCycle])).rows[0].n, 0);
  const evidence = { kind: 'owned-organization-payroll-acceptance-v1', receipt: receiptPath, draftJob, staleReviewJob, finalJob, revokedJob: revoked, sourcePrincipal: source.principal, checkerUser: target.checker, checkerPrincipal: receipt.checkerPrincipal, result: 'GREEN' };
  fs.writeFileSync(path.join(temp, 'acceptance.json'), JSON.stringify(evidence, null, 2));
  console.log('PASS genuine RS256 foreign preparation, current independent local review, foreign generation, financial attribution and queued revocation', temp);
}
main().catch(error => { console.error(error.stack); process.exitCode = 1; }).finally(async () => {
  for (const { child } of children) if (child.exitCode === null) child.kill();
  for (const db of clients) await db.end();
});
