// Genuine signed EmployeeCreate acceptance. Uses queued prebuilt binaries only.
// No Docker, implicit target, .env loading, fabricated policy or verifier bypass.
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { createHash, createSign, generateKeyPairSync, randomUUID } = require('node:crypto');
const fs = require('node:fs');
const net = require('node:net');
const path = require('node:path');
const { Client } = require('../../hrms-database/node_modules/pg');

const workspace = path.resolve(__dirname, '../..');
const read = file => JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
const hash = file => createHash('sha256').update(fs.readFileSync(file)).digest('hex');
const uuid = value => assert.match(value, /^[a-f0-9]{8}-[a-f0-9]{4}-[1-5][a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/);

function load(file) {
  const receiptPath = fs.realpathSync(file || 'EXPLICIT_OWNED_EMPLOYEE_RECEIPT_REQUIRED');
  const record = read(receiptPath);
  assert.equal(record.kind, 'owned-organization-employee-workflow-v1');
  assert.equal(path.basename(receiptPath), 'organization-employee.json');
  const manifestPath = fs.realpathSync(record.sourceManifest);
  assert.equal(hash(manifestPath), record.manifestSha256);
  const manifest = read(manifestPath);
  assert.equal(manifest.kind, 'owned-local-controls-fixture-v1');
  assert.equal(manifest.host, '127.0.0.1'); assert.equal(manifest.port, 52735); assert.equal(manifest.user, 'controls_fixture');
  const root = fs.realpathSync(manifest.root);
  assert.equal(path.dirname(root), path.join(workspace, '.codex-tmp'));
  assert.match(manifest.fixtureId, /^[a-f0-9]{32}$/);
  assert.equal(path.basename(root), 'controls-fixture-' + manifest.fixtureId);
  assert.equal(manifestPath, path.join(root, 'manifest.json'));
  assert.equal(fs.realpathSync(manifest.data), fs.realpathSync(path.join(root, 'data')));
  assert.equal(path.dirname(path.dirname(receiptPath)), root);
  const parts = ['source', 'target'].map(name => {
    const partPath = fs.realpathSync(record[name + 'Receipt']);
    assert.equal(hash(partPath), record[name + 'ReceiptSha256']);
    assert.equal(path.dirname(path.dirname(partPath)), root);
    assert.match(path.basename(path.dirname(partPath)), /^fullchain-[a-f0-9]{32}$/);
    assert.equal(path.basename(partPath), 'receipt.json');
    const part = read(partPath);
    assert.equal(part.kind, 'owned-controls-fullchain-v1'); assert.equal(part.domain, 'migration');
    assert.equal(part.database, 'hrms_controls_migration_' + manifest.fixtureId.slice(0, 12));
    assert.equal(part.database, manifest.databases.migration);
    assert(Number.isSafeInteger(part.tenantReceipts) && part.tenantReceipts > 0); assert.match(part.schema, /^controls_chain_[0-9]{10,25}$/);
    uuid(part.tenant);
    assert.equal(fs.realpathSync(part.sourceManifest), manifestPath);
    assert.equal(fs.realpathSync(part.directory), path.dirname(partPath));
    assert.equal(part.migrationReceiptSha256, record[name + 'MigrationSha256']);
    return part;
  });
  const [source, target] = parts;
  assert.notEqual(source.tenant, target.tenant); assert.notEqual(source.schema, target.schema);
  assert.equal(source.tenantReceipts, target.tenantReceipts);
  assert.equal(fs.realpathSync(record.targetReceipt), path.join(path.dirname(receiptPath), 'receipt.json'));
  const suffix = path.basename(path.dirname(receiptPath)).slice('fullchain-'.length);
  assert.equal(record.runtimeRole, 'org_employee_native_' + suffix.slice(0, 16));
  assert.equal(hash(path.join(path.dirname(receiptPath), 'organization-employee-seed.sql')), record.runtimeContractSha256);
  const ids = ['sourceUser', 'sourceRole', 'principal', 'organization', 'sourceLink', 'sourceMembership', 'targetMembership', 'organizationRole', 'binding', 'policyAdmin', 'policyRole', 'workflow', 'workflowStep'].map(name => record[name]);
  ids.forEach(uuid); assert.equal(new Set(ids).size, ids.length);
  return { receiptPath, record, manifest, source, target };
}

async function main(file, importBinaryPath) {
  const f = load(file);
  const { record, manifest, source, target, receiptPath } = f;
  const importBinary = fs.realpathSync(importBinaryPath || 'EXPLICIT_PREBUILT_IMPORT_TEST_REQUIRED');
  assert.equal(path.dirname(importBinary), path.join(workspace, 'hrms-svc/target/debug/deps'));
  assert.match(path.basename(importBinary), /^employee_code_concurrency-[a-f0-9]+\.exe$/);
  const clients = [], children = [];
  let directory, barrierDirectory, barrierBinding, pendingCreate, pendingPolicy;
  const evidence = { kind: 'owned-organization-employee-acceptance-v1', receipt: receiptPath, receiptSha256: hash(receiptPath), result: 'FAILED', services: [], creations: [] };
  async function connect(part) {
    const db = new Client({ connectionString: `postgres://controls_fixture@127.0.0.1:52735/${part.database}?sslmode=disable`, options: `-c search_path=${part.schema},public` });
    await db.connect(); clients.push(db);
    const identity = (await db.query("SELECT current_database() AS db,current_user AS actor,current_schema() AS schema,host(inet_server_addr()) AS host,inet_server_port() AS port,current_setting('data_directory') AS data")).rows[0];
    assert.equal(fs.realpathSync(identity.data), fs.realpathSync(manifest.data)); delete identity.data;
    assert.deepEqual(identity, { db: part.database, actor: 'controls_fixture', schema: part.schema, host: '127.0.0.1', port: 52735 });
    assert.deepEqual((await db.query('SELECT tenant_id FROM tenant_email_settings LIMIT 2')).rows, [{ tenant_id: part.tenant }]);
    const rows = (await db.query('SELECT jsonb_agg(jsonb_build_array(id,author,filename,md5sum,exectype) ORDER BY orderexecuted,id,author,filename) AS chain,count(*)::int AS n FROM databasechangelog')).rows[0];
    assert.equal(rows.n, part.tenantReceipts); assert.equal(createHash('sha256').update(JSON.stringify(rows.chain)).digest('hex'), part.migrationReceiptSha256);
    assert.equal((await db.query("SELECT count(*)::int AS n FROM databasechangelog WHERE id='0157-001-probation-applicability'")).rows[0].n, 1);
    return db;
  }
  async function freePort() {
    const server = net.createServer();
    await new Promise((resolve, reject) => server.listen(0, '127.0.0.1', resolve).once('error', reject));
    const port = server.address().port; await new Promise(resolve => server.close(resolve));
    return port;
  }
  function key(label) {
    const { privateKey, publicKey } = generateKeyPairSync('rsa', { modulusLength: 2048 });
    const privateFile = path.join(directory, label + '.private.pem'), publicFile = path.join(directory, label + '.public.pem');
    fs.writeFileSync(privateFile, privateKey.export({ type: 'pkcs8', format: 'pem' }), { mode: 0o600 });
    fs.writeFileSync(publicFile, publicKey.export({ type: 'spki', format: 'pem' }), { mode: 0o600 });
    return { privateKey, privateFile, publicFile, kid: 'owned-e6-' + label };
  }
  function start(binary, variables, label, arguments_ = []) {
    assert(fs.existsSync(binary), `Queued prebuilt ${label} binary required`);
    const env = {};
    for (const [name, value] of Object.entries(process.env)) if (/^(PATH|SYSTEMROOT|WINDIR|SYSTEMDRIVE|TEMP|TMP|USERPROFILE|APPDATA|LOCALAPPDATA|PROGRAMDATA|PROGRAMFILES|PROGRAMFILES\(X86\))$/i.test(name)) env[name] = value;
    const log = fs.createWriteStream(path.join(directory, label + '.log'), { flags: 'ax' });
    const child = spawn(binary, arguments_, { cwd: path.join(workspace, 'hrms-svc'), env: { ...env, RUST_LOG: 'warn', ...variables }, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
    const exited = new Promise(resolve => { child.once('exit', (code, signal) => resolve({ code, signal })); child.once('error', () => resolve({ spawnError: true })); });
    child.stdout.pipe(log); child.stderr.pipe(log);
    const item = { child, exited, label, log }; children.push(item);
    evidence.services.push({ label, pid: child.pid });
    fs.writeFileSync(path.join(directory, 'acceptance.json'), JSON.stringify(evidence, null, 2));
    console.log(`SERVICE ${label} pid=${child.pid}`);
    return item;
  }
  async function ready(url, label) {
    for (let attempt = 0; attempt < 100; attempt++) {
      assert(!children.some(item => item.label === label && item.child.exitCode !== null), label + ' exited; inspect owned log');
      try { if ((await fetch(url, { redirect: 'error', signal: AbortSignal.timeout(500) })).ok) return; } catch { /* bounded startup */ }
      await new Promise(resolve => setTimeout(resolve, 150));
    }
    throw new Error(label + ' not ready; inspect retained log');
  }
  function releaseImport() {
    if (!barrierBinding) return;
    const file = path.join(barrierDirectory, 'import-release.json');
    if (fs.existsSync(file)) assert.deepEqual(read(file), barrierBinding);
    else fs.writeFileSync(file, JSON.stringify(barrierBinding), { flag: 'wx' });
  }
  async function waitFile(name, child) {
    const file = path.join(barrierDirectory, name);
    for (let attempt = 0; attempt < 150; attempt++) {
      if (fs.existsSync(file)) return read(file);
      assert(child.child.exitCode === null, 'Import barrier exited before its evidence; inspect retained log');
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    throw new Error('Import barrier timed out before ' + name);
  }
  try {
    const sourceDb = await connect(source), db = await connect(target);
    const fresh = (await db.query('SELECT (SELECT count(*)::int FROM employee) AS employees,(SELECT count(*)::int FROM employee_code_policy) AS policies,(SELECT count(*)::int FROM employee_code_audit) AS audits,(SELECT count(*)::int FROM organization_command_receipt) AS receipts,(SELECT count(*)::int FROM probation_policy_version) AS probation_policies,(SELECT count(*)::int FROM probation_admission) AS admissions')).rows[0];
    assert.deepEqual(fresh, { employees: 0, policies: 0, audits: 0, receipts: 0, probation_policies: 0, admissions: 0 }, 'Requires a new unused Employee target; never reset consumed history');
    assert.equal((await sourceDb.query('SELECT count(*)::int AS n FROM "user" WHERE tenant_id=$1 AND id=$2 AND is_active AND NOT is_deleted AND NOT must_change_password', [source.tenant, record.sourceUser])).rows[0].n, 1);
    directory = path.join(path.dirname(receiptPath), 'signed-employee-' + randomUUID().replaceAll('-', '')); fs.mkdirSync(directory);
    const clientKey = key('source-client'), policyKey = key('policy-client'), orgKey = key('organization'), employeeKey = key('employee'), delegation = key('delegation');
    const [authPort, orgPort, employeePort] = await Promise.all([freePort(), freePort(), freePort()]);
    assert.equal(new Set([authPort, orgPort, employeePort]).size, 3);
    const authBase = `http://127.0.0.1:${authPort}`, orgBase = `http://127.0.0.1:${orgPort}`, employeeBase = `http://127.0.0.1:${employeePort}`;
    const trust = (signer, service, tenants) => ({ kid: signer.kid, service, tenant_ids: tenants, public_key_file: signer.publicFile });
    const service = (name, signer, trusted) => ({ KABIPAY_SERVICE_ID: name, KABIPAY_SERVICE_KEY_ID: signer.kid, KABIPAY_SERVICE_PRIVATE_KEY_FILE: signer.privateFile, KABIPAY_SERVICE_TRUST_KEYS: JSON.stringify(trusted) });
    const binary = path.join(workspace, 'hrms-svc/target/debug/examples/organization_employee_owned.exe');
    const common = { KABIPAY_ORGANIZATION_EMPLOYEE_FIXTURE: receiptPath };
    const publicDelegation = JSON.stringify({ [delegation.kid]: delegation.publicFile });
    start(binary, { ...common, KABIPAY_EMPLOYEE_FIXTURE_MODE: 'source-auth', KABIPAY_FIXTURE_PORT: String(authPort), KABIPAY_CLIENT_JWT_MODE: 'rs256', KABIPAY_CLIENT_JWT_PUBLIC_KEYS: JSON.stringify([{ kid: clientKey.kid, tenant_ids: [source.tenant], public_key_file: clientKey.publicFile }]), KABIPAY_SERVICE_TRUST_KEYS: JSON.stringify([trust(orgKey, 'kabipay-organization', [source.tenant, target.tenant])]) }, 'source-auth');
    await ready(authBase + '/health', 'source-auth');
    start(path.join(workspace, 'hrms-svc/target/debug/kabipay-organization.exe'), {
      KABIPAY_ORGANIZATION_PORT: String(orgPort), KABIPAY_ORGANIZATION_DATABASE_URL: `postgres://controls_fixture@127.0.0.1:52735/${target.database}?sslmode=disable`,
      KABIPAY_ORGANIZATION_IDENTITY_ENDPOINTS: JSON.stringify({ [source.tenant]: authBase + '/auth/client/organization-identity' }),
      KABIPAY_ORGANIZATION_EXECUTION_ENABLED: 'true', KABIPAY_ORGANIZATION_RUNTIME_ENDPOINTS: JSON.stringify({ [target.tenant]: { 'kabipay-employee': employeeBase + '/internal/organization/command' } }),
      KABIPAY_ORGANIZATION_DELEGATION_KEY_ID: delegation.kid, KABIPAY_ORGANIZATION_DELEGATION_PRIVATE_KEY_FILE: delegation.privateFile, KABIPAY_ORGANIZATION_DELEGATION_PUBLIC_KEYS: publicDelegation,
      ...service('kabipay-organization', orgKey, [trust(employeeKey, 'kabipay-employee', [target.tenant])]),
    }, 'organization');
    start(binary, { ...common, KABIPAY_EMPLOYEE_FIXTURE_MODE: 'employee', KABIPAY_FIXTURE_PORT: String(employeePort), KABIPAY_ORGANIZATION_POLICY_URL: orgBase, KABIPAY_ORGANIZATION_DELEGATION_PUBLIC_KEYS: publicDelegation,
      KABIPAY_CLIENT_JWT_MODE: 'rs256', KABIPAY_CLIENT_JWT_PUBLIC_KEYS: JSON.stringify([{ kid: policyKey.kid, tenant_ids: [target.tenant], public_key_file: policyKey.publicFile }]),
      ...service('kabipay-employee', employeeKey, [trust(orgKey, 'kabipay-organization', [target.tenant])]),
    }, 'employee');
    await ready(orgBase + '/healthz', 'organization'); await ready(employeeBase + '/health', 'employee');
    const scopes = (await sourceDb.query("SELECT p.resource||':'||p.action AS permission,s.scope_type FROM user_role ur JOIN role r ON r.id=ur.role_id JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id JOIN permission_scope s ON s.role_id=r.id AND s.tenant_id=r.tenant_id AND s.resource=p.resource AND s.action=p.action WHERE ur.user_id=$1 AND r.tenant_id=$2 AND NOT r.is_deleted", [record.sourceUser, source.tenant])).rows;
    assert.deepEqual(scopes, [{ permission: 'employee:manage', scope_type: 'ALL' }]);
    const now = Math.floor(Date.now() / 1000);
    const claims = { sub: record.sourceUser, tenant_id: source.tenant, iss: 'kabipay-client', aud: 'kabipay-client-api', nbf: now, iat: now, exp: now + 600, email: 'e6-source@example.invalid', employee_id: null, must_change_password: false, roles: [], permissions: ['employee:manage'], permission_scopes: { 'employee:manage': 'ALL' }, resource_scopes: {} };
    const encode = value => Buffer.from(JSON.stringify(value)).toString('base64url');
    const input = encode({ alg: 'RS256', typ: 'hrms-client+jwt', kid: clientKey.kid }) + '.' + encode(claims);
    const token = input + '.' + createSign('RSA-SHA256').update(input).end().sign(clientKey.privateKey).toString('base64url');
    const policyScopes = (await db.query("SELECT p.resource||':'||p.action AS permission,s.scope_type FROM user_role ur JOIN role r ON r.id=ur.role_id JOIN role_permission rp ON rp.role_id=r.id JOIN permission p ON p.id=rp.permission_id JOIN permission_scope s ON s.role_id=r.id AND s.tenant_id=r.tenant_id AND s.resource=p.resource AND s.action=p.action WHERE ur.user_id=$1 AND r.tenant_id=$2 AND NOT r.is_deleted", [record.policyAdmin, target.tenant])).rows;
    assert.deepEqual(policyScopes, [{ permission: 'employee:probation_manage', scope_type: 'ALL' }]);
    const policyClaims = { ...claims, sub: record.policyAdmin, tenant_id: target.tenant, email: 'e1-policy@example.invalid', permissions: ['employee:probation_manage'], permission_scopes: { 'employee:probation_manage': 'ALL' } };
    const policyInput = encode({ alg: 'RS256', typ: 'hrms-client+jwt', kid: policyKey.kid }) + '.' + encode(policyClaims);
    const policyToken = policyInput + '.' + createSign('RSA-SHA256').update(policyInput).end().sign(policyKey.privateKey).toString('base64url');
    async function configurePolicy(expectedVersion, mode) {
      const response = await fetch(employeeBase + '/fixture/probation-policy', { method: 'POST', headers: { 'content-type': 'application/json', authorization: 'Bearer ' + policyToken }, body: JSON.stringify({ expectedVersion, mode }), redirect: 'error', signal: AbortSignal.timeout(45000) });
      assert.equal(response.status, 200, 'Real authenticated production policy configuration must succeed');
      const policy = await response.json(); uuid(policy.id); assert.equal(policy.version, expectedVersion + 1); assert.equal(policy.mode, mode);
      assert.equal(policy.workflowId, mode === 'NO_NEW_HIRES' ? null : record.workflow);
      const saved = (await db.query('SELECT created_by,applicability_mode,employment_types,workflow_id FROM probation_policy_version WHERE tenant_id=$1 AND id=$2', [target.tenant, policy.id])).rows;
      assert.deepEqual(saved, [{ created_by: record.policyAdmin, applicability_mode: mode, employment_types: [], workflow_id: policy.workflowId }]);
      return policy;
    }
    let activePolicy = await configurePolicy(0, 'NO_NEW_HIRES');
    evidence.policies = [activePolicy];
    const mutation = 'mutation($o:UUID!,$m:UUID!,$c:OrganizationCommandInput!){executeOrganizationCommand(organizationId:$o,membershipId:$m,command:$c){commandId status resourceVersion result}}';
    async function send(command, denied = false) {
      const response = await fetch(orgBase + '/graphql', { method: 'POST', headers: { 'content-type': 'application/json', authorization: 'Bearer ' + token, 'x-login-company-id': source.tenant }, body: JSON.stringify({ query: mutation, variables: { o: record.organization, m: record.targetMembership, c: command } }), redirect: 'error', signal: AbortSignal.timeout(45000) });
      const body = await response.json(), result = body.data?.executeOrganizationCommand;
      if (denied) { assert(body.errors?.length || response.status >= 400 || result?.status === 'REJECTED', 'Expected manual code to be rejected'); return; }
      assert.equal(response.status, 200); assert(!body.errors?.length, JSON.stringify(body.errors));
      assert.equal(result?.status, 'COMMITTED'); assert.equal(result.commandId, command.commandId);
      return result;
    }
    async function snapshot() {
      return (await db.query('SELECT (SELECT count(*)::int FROM employee) AS employees,(SELECT high_water::int FROM employee_code_policy WHERE tenant_id=$1) AS high_water,(SELECT count(*)::int FROM employee_code_audit) AS audits,(SELECT count(*)::int FROM organization_command_receipt) AS receipts,(SELECT count(*)::int FROM probation_admission) AS admissions,(SELECT count(*)::int FROM probation_case_revision) AS cases', [target.tenant])).rows[0];
    }
    const createCommand = (joining, code, extra = {}) => ({ commandId: randomUUID(), resourceId: randomUUID(), expectedVersion: 1, operation: 'EMPLOYEE_CREATE', payload: { first_name: 'Signed', last_name: code, date_of_joining: joining, ...extra } });
    async function create(joining, expectedCode, command = createCommand(joining, expectedCode), required = false) {
      const result = await send(command);
      assert.equal(result.result.employee_id, command.resourceId); assert.equal(result.result.employee_code, expectedCode); assert.equal(result.result.date_of_joining, joining);
      const employee = (await db.query('SELECT employee_code,date_of_joining::text,user_id,status FROM employee WHERE tenant_id=$1 AND id=$2', [target.tenant, command.resourceId])).rows;
      assert.deepEqual(employee, [{ employee_code: expectedCode, date_of_joining: joining, user_id: null, status: required ? 'PROBATION' : 'ACTIVE' }]);
      const provenance = (await db.query('SELECT source_user_id,source_tenant_id,principal_id,command_id FROM organization_command_receipt WHERE tenant_id=$1 AND command_id=$2', [target.tenant, command.commandId])).rows;
      assert.deepEqual(provenance, [{ source_user_id: record.sourceUser, source_tenant_id: source.tenant, principal_id: record.principal, command_id: command.commandId }]);
      const audits = (await db.query("SELECT actor_id,snapshot FROM employee_code_audit WHERE tenant_id=$1 AND employee_id=$2 AND operation='ALLOCATE'", [target.tenant, command.resourceId])).rows;
      assert.equal(audits.length, 1); assert.equal(audits[0].actor_id, record.sourceUser);
      assert.deepEqual(audits[0].snapshot, { employeeCode: expectedCode, source: 'organization', commandId: command.commandId, principalId: record.principal, sourceTenantId: source.tenant });
      const admissions = (await db.query('SELECT id,policy_id,business_date::text,result,actor_kind,actor_user_id,source_tenant_id,organization_principal_id,organization_command_id FROM probation_admission WHERE tenant_id=$1 AND employee_id=$2', [target.tenant, command.resourceId])).rows;
      assert.equal(admissions.length, 1);
      assert.deepEqual({ ...admissions[0], id: undefined }, { id: undefined, policy_id: activePolicy.id, business_date: activePolicy.effectiveFrom, result: required ? 'REQUIRED' : 'NOT_APPLICABLE', actor_kind: 'ORGANIZATION', actor_user_id: record.sourceUser, source_tenant_id: source.tenant, organization_principal_id: record.principal, organization_command_id: command.commandId });
      evidence.creations.push({ employeeId: command.resourceId, commandId: command.commandId, code: expectedCode, joining, provenance: provenance[0], audit: audits[0], admission: admissions[0] });
      return { command, result, admission: admissions[0] };
    }
    // Invoke the actual production import lock helper through its precompiled,
    // receipt-bound ignored test. It uses retained alias views solely because
    // the production helper correctly refuses controls_chain_* schema names.
    barrierBinding = { nonce: randomUUID(), receiptSha256: hash(receiptPath) };
    barrierDirectory = path.join(path.dirname(receiptPath), 'signed-employee-' + barrierBinding.nonce.replaceAll('-', ''));
    fs.mkdirSync(barrierDirectory);
    const holder = start(importBinary, { ...common, HRMS_ORG_IMPORT_CONTENTION_RECEIPT: receiptPath, HRMS_ORG_IMPORT_CONTENTION_DIRECTORY: barrierDirectory, HRMS_ORG_IMPORT_CONTENTION_NONCE: barrierBinding.nonce }, 'import-barrier', ['--ignored', '--exact', 'organization_employee_import_barrier_owned', '--nocapture']);
    const locked = await waitFile('import-locked.json', holder);
    assert.equal(locked.kind, 'owned-org-import-barrier-v1'); assert.equal(locked.state, 'LOCKED');
    assert.equal(locked.nonce, barrierBinding.nonce); assert.equal(locked.receiptSha256, barrierBinding.receiptSha256);
    assert.equal(locked.database, target.database); assert.equal(locked.schema, target.schema); assert.equal(locked.tenant, target.tenant);
    assert.equal(locked.aliasSchema, 'tenant_org_lock_' + barrierBinding.nonce.replaceAll('-', ''));
    assert(Number.isSafeInteger(locked.pid) && locked.pid > 0);
    const actualTables = (await db.query('SELECT tablename FROM pg_tables WHERE schemaname=$1 ORDER BY tablename', [target.schema])).rows.map(row => row.tablename);
    assert.deepEqual(locked.tables, actualTables);
    const liveHolder = (await db.query('SELECT datname,usename,state FROM pg_stat_activity WHERE pid=$1', [locked.pid])).rows;
    assert.equal(liveHolder.length, 1); assert.equal(liveHolder[0].datname, target.database); assert.equal(liveHolder[0].usename, 'controls_fixture');
    assert(['active', 'idle in transaction'].includes(liveHolder[0].state));
    const held = (await db.query("SELECT DISTINCT c.relname FROM pg_locks l JOIN pg_class c ON c.oid=l.relation JOIN pg_namespace n ON n.oid=c.relnamespace WHERE l.pid=$1 AND l.granted AND l.mode='ShareRowExclusiveLock' AND n.nspname=$2 ORDER BY c.relname", [locked.pid, target.schema])).rows.map(row => row.relname);
    assert.deepEqual(held, actualTables, 'The actual target relation locks must be held; alias names alone are insufficient');
    const advisoryLocks = [];
    for (const name of ['company-account-admin', 'employee-code', 'probation-policy']) {
      const key = `${name}:${target.tenant}`;
      const lock = (await db.query("WITH key AS (SELECT hashtextextended($1,0) AS value) SELECT count(*)::int AS n FROM pg_locks l CROSS JOIN key WHERE l.pid=$2 AND l.locktype='advisory' AND l.granted AND l.objsubid=1 AND l.classid::bigint=((key.value>>32)&4294967295) AND l.objid::bigint=(key.value&4294967295)", [key, locked.pid])).rows[0];
      assert.equal(lock.n, 1, 'Actual import helper must hold the exact ' + name + ' advisory before target table freeze');
      advisoryLocks.push(key);
    }
    const firstCommand = createCommand('2026-12-19', 'EMP0001');
    pendingCreate = create('2026-12-19', 'EMP0001', firstCommand).then(result => ({ result }), error => ({ error }));
    let waiting;
    for (let attempt = 0; attempt < 100; attempt++) {
      // Observe the precise source-defined account lock, rather than accepting
      // any relation/code wait as evidence of the corrected ordering.
      waiting = (await db.query("WITH key AS (SELECT hashtextextended($1,0) AS value) SELECT a.pid FROM pg_stat_activity a JOIN pg_locks l ON l.pid=a.pid CROSS JOIN key WHERE a.datname=current_database() AND a.usename=$2 AND a.wait_event='advisory' AND $3=ANY(pg_blocking_pids(a.pid)) AND l.locktype='advisory' AND NOT l.granted AND l.objsubid=1 AND l.classid::bigint=((key.value>>32)&4294967295) AND l.objid::bigint=(key.value&4294967295)", [`company-account-admin:${target.tenant}`, record.runtimeRole, locked.pid])).rows;
      if (waiting.length === 1) break;
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    assert.equal(waiting.length, 1, 'Signed EmployeeCreate must wait on account before resource-version/table writes');
    const createWaiterPid = waiting[0].pid;
    pendingPolicy = configurePolicy(1, 'ALL_NEW_HIRES').then(result => ({ result }), error => ({ error }));
    let policyWaiting;
    for (let attempt = 0; attempt < 100; attempt++) {
      policyWaiting = (await db.query("WITH key AS (SELECT hashtextextended($1,0) AS value) SELECT a.pid FROM pg_stat_activity a JOIN pg_locks l ON l.pid=a.pid CROSS JOIN key WHERE a.datname=current_database() AND a.usename=$2 AND a.pid<>$4 AND a.wait_event='advisory' AND $3=ANY(pg_blocking_pids(a.pid)) AND l.locktype='advisory' AND NOT l.granted AND l.objsubid=1 AND l.classid::bigint=((key.value>>32)&4294967295) AND l.objid::bigint=(key.value&4294967295)", [`company-account-admin:${target.tenant}`, record.runtimeRole, locked.pid, createWaiterPid])).rows;
      if (policyWaiting.length === 1) break;
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    assert.equal(policyWaiting.length, 1, 'Real policy configuration queued after creation must wait on account before workflow/policy table locks');
    assert.equal((await db.query('SELECT count(*)::int AS n FROM organization_resource_version WHERE tenant_id=$1 AND resource_id=$2', [target.tenant, firstCommand.resourceId])).rows[0].n, 0);
    assert.deepEqual((await db.query('SELECT id,version FROM probation_policy_version ORDER BY version')).rows, [{ id: activePolicy.id, version: 1 }], 'Neither queued caller may write a policy before release');
    releaseImport();
    const completed = await waitFile('import-complete.json', holder);
    assert.deepEqual(completed, { ...locked, state: 'RELEASED' });
    const helperExit = await Promise.race([holder.exited, new Promise(resolve => setTimeout(() => resolve({ timeout: true }), 5000))]);
    assert.equal(helperExit.code, 0, 'Actual import-helper native must finish successfully');
    const pending = await pendingCreate; if (pending.error) throw pending.error;
    const first = pending.result;
    const configured = await pendingPolicy; if (configured.error) throw configured.error;
    assert.equal(first.admission.policy_id, activePolicy.id); assert.equal(first.admission.result, 'NOT_APPLICABLE');
    assert.deepEqual((await db.query('SELECT id,version FROM probation_policy_version ORDER BY version')).rows, [{ id: activePolicy.id, version: 1 }, { id: configured.result.id, version: 2 }]);
    evidence.policies.push(configured.result);
    evidence.importOrdering = { directory: barrierDirectory, locked, completed, advisoryLocks, waiterPid: createWaiterPid, policyWaiterPid: policyWaiting[0].pid, serializedAdmission: first.admission, serializedPolicy: configured.result, commandId: firstCommand.commandId, helperBinarySha256: hash(importBinary), helperExit, claim: 'actual import lock helper plus genuine signed creation and authenticated policy configure ordering; not full import business acceptance' };
    activePolicy = await configurePolicy(2, 'NO_NEW_HIRES'); evidence.policies.push(activePolicy);
    const beforeReplay = await snapshot(); assert.deepEqual(await send(first.command), first.result); assert.deepEqual(await snapshot(), beforeReplay);
    await create('2026-12-20', 'EMP0002'); await create('2010-01-01', 'EMP0003');
    assert.equal((await db.query('SELECT employee_code FROM employee WHERE tenant_id=$1 AND id=$2', [target.tenant, first.command.resourceId])).rows[0].employee_code, 'EMP0001');
    const manual = { commandId: randomUUID(), resourceId: randomUUID(), expectedVersion: 1, operation: 'EMPLOYEE_CREATE', payload: { employee_code: 'MANUAL', first_name: 'Manual', last_name: 'Rejected', date_of_joining: '2026-12-19' } };
    const beforeManual = await snapshot(); await send(manual, true); assert.deepEqual(await snapshot(), beforeManual);
    assert.equal((await db.query('SELECT count(*)::int AS n FROM employee WHERE id=$1', [manual.resourceId])).rows[0].n, 0);
    await create('2026-12-21', 'EMP0004');
    assert.deepEqual(await snapshot(), { employees: 4, high_water: 4, audits: 4, receipts: 4, admissions: 4, cases: 0 });
    assert.deepEqual((await db.query('SELECT id FROM "user" ORDER BY id')).rows, [{ id: record.policyAdmin }], 'Only the distinct real policy administrator is local; foreign creator has no target account');
    const ascending = (await db.query('SELECT employee_code FROM employee WHERE tenant_id=$1 AND NOT is_deleted ORDER BY date_of_joining ASC NULLS LAST,employee_code,id', [target.tenant])).rows.map(row => row.employee_code);
    assert.deepEqual(ascending, ['EMP0003', 'EMP0001', 'EMP0002', 'EMP0004']);
    const frozenNo = evidence.creations.map(row => row.admission);
    activePolicy = await configurePolicy(3, 'ALL_NEW_HIRES'); evidence.policies.push(activePolicy);
    const beforePolicyReplay = await snapshot(); assert.deepEqual(await send(first.command), first.result); assert.deepEqual(await snapshot(), beforePolicyReplay);
    const required = await create('2026-12-22', 'EMP0005', undefined, true);
    const cases = (await db.query('SELECT id,admission_id,policy_id,created_by,state,workflow_instance_id,topology,joining_date::text FROM probation_case_revision WHERE tenant_id=$1 AND employee_id=$2', [target.tenant, required.command.resourceId])).rows;
    assert.equal(cases.length, 1); const probation = cases[0];
    assert.equal(probation.admission_id, required.admission.id); assert.equal(probation.policy_id, activePolicy.id); assert.equal(probation.created_by, null);
    assert.equal(probation.state, 'BLOCKED'); assert.equal(probation.topology, 'HR_ONLY'); assert.equal(probation.joining_date, '2026-12-22');
    assert.deepEqual((await db.query('SELECT workflow_id,entity_type,entity_id,status,current_step_id FROM workflow_instance WHERE tenant_id=$1 AND id=$2', [target.tenant, probation.workflow_instance_id])).rows, [{ workflow_id: record.workflow, entity_type: 'PROBATION_CONFIRMATION', entity_id: probation.id, status: 'IN_PROGRESS', current_step_id: record.workflowStep }]);
    const routing = (await db.query('SELECT o.kind,o.recipient_user_id,n.type,n.action_url FROM probation_notification_occurrence o JOIN notification n ON n.tenant_id=o.tenant_id AND n.id=o.notification_id WHERE o.tenant_id=$1 AND o.case_revision_id=$2', [target.tenant, probation.id])).rows;
    assert.deepEqual(routing, [{ kind: 'ROUTING_TASK', recipient_user_id: record.policyAdmin, type: 'EMPLOYEE_PROBATION', action_url: '/probation/reviews' }]);
    const requiredReplay = await snapshot(); assert.deepEqual(await send(required.command), required.result); assert.deepEqual(await snapshot(), requiredReplay);
    for (const admission of frozenNo) assert.deepEqual((await db.query('SELECT id,policy_id,business_date::text,result,actor_kind,actor_user_id,source_tenant_id,organization_principal_id,organization_command_id FROM probation_admission WHERE tenant_id=$1 AND id=$2', [target.tenant, admission.id])).rows, [admission]);
    assert.equal((await db.query('SELECT count(*)::int AS n FROM "user" WHERE id=$1', [record.sourceUser])).rows[0].n, 0);
    evidence.requiredHire = { employeeId: required.command.resourceId, admission: required.admission, case: probation, routing, replayCounts: requiredReplay };
    evidence.result = 'GREEN'; evidence.replay = { commandId: first.command.commandId, unchanged: beforeReplay }; evidence.manualRejected = { commandId: manual.commandId, unchanged: beforeManual }; evidence.joiningOrder = ascending;
    evidence.sources = Object.fromEntries(['crates/kabipay-employee/src/organization_admin.rs', 'crates/kabipay-employee/src/organization.rs', 'crates/kabipay-employee/src/services/employee_code_service.rs', 'crates/kabipay-organization-tenant/src/transport.rs', 'crates/kabipay-tenant-import/src/apply.rs', 'crates/kabipay-tenant-import/src/preview.rs', 'crates/kabipay-tenant-import/tests/employee_code_concurrency.rs', 'crates/kabipay-employee/examples/organization_employee_owned.rs', 'crates/kabipay-employee/examples/support/owned_organization_employee.rs', 'scripts/prepare_organization_employee_owned.py', 'scripts/test-organization-employee-owned.cjs'].map(file => [file, hash(path.join(workspace, 'hrms-svc', file))]));
    evidence.binaries = Object.fromEntries([binary, path.join(workspace, 'hrms-svc/target/debug/kabipay-organization.exe'), importBinary].map(file => [path.relative(workspace, file), hash(file)]));
    console.log('PASS genuine signed EmployeeCreate sequence, backdated DOJ, exact replay, manual denial and verified audit provenance');
  } finally {
    // Release the production-helper holder on every failure path before killing
    // children. A pending business command is observed once, never resubmitted.
    try { releaseImport(); } catch { evidence.releaseFailed = true; }
    const holder = children.find(item => item.label === 'import-barrier');
    if (holder && holder.child.exitCode === null) {
      const exit = await Promise.race([holder.exited, new Promise(resolve => setTimeout(() => resolve({ timeout: true }), 3000))]);
      if (exit.timeout) holder.child.kill();
    }
    if (pendingCreate) {
      const outcome = await pendingCreate;
      if (outcome.error) evidence.pendingCommand = { status: 'FAILED' };
      else evidence.pendingCommand = { status: 'COMMITTED', commandId: outcome.result.command.commandId };
    }
    if (pendingPolicy) {
      const outcome = await pendingPolicy;
      evidence.pendingPolicy = outcome.error ? { status: 'FAILED' } : { status: 'COMMITTED', id: outcome.result.id, version: outcome.result.version };
    }
    const cleanup = [];
    for (const item of children) {
      if (item.child.exitCode === null) item.child.kill();
      const outcome = await Promise.race([item.exited, new Promise(resolve => { const timer = setTimeout(() => resolve({ timeout: true }), 5000); timer.unref(); })]);
      item.log.end(); cleanup.push({ label: item.label, pid: item.child.pid, ...outcome });
    }
    const databases = await Promise.allSettled(clients.map(db => db.end()));
    if (databases.some(result => result.status === 'rejected')) evidence.databaseCleanupFailed = true;
    if (cleanup.some(item => item.timeout)) { evidence.result = 'FAILED_CLEANUP'; process.exitCode = 1; }
    evidence.cleanup = cleanup;
    if (directory) { fs.writeFileSync(path.join(directory, 'acceptance.json'), JSON.stringify(evidence, null, 2)); console.log('Owned Employee evidence:', path.join(directory, 'acceptance.json')); }
  }
}
if (require.main === module) main(process.argv[2], process.argv[3]).catch(error => { console.error(error.stack); process.exitCode = 1; });
module.exports = { load };
