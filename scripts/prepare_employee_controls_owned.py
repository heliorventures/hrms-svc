"""Additive current-chain controls fixture, with immutable original/witness evidence."""
import argparse
from copy import deepcopy
import hashlib
import json
from pathlib import Path
import re
import uuid

from prepare_organization_employee_owned import (
    ADMISSION_MIGRATION, NATIVE_ACTORS, NATIVE_IDS, WORKSPACE, identifier,
    native_runtime_contract, read, uid, validate_native_inputs,
)

TARGET_DIRECTORY = 'fullchain-bc6f8c5d15164ab0be5a93b3fe92f352'
NEW_IDS = ('auxiliaryRole', 'builtinRole', 'foreignPermission', 'targetUser', 'secondAdmin')
EMPTY_TABLES = ('employee', 'employee_code_policy', 'employee_code_audit', 'employee_create_receipt',
                'tenant_role_audit', 'probation_policy_version', 'probation_admission',
                'probation_admission_review', 'probation_case_revision', 'prejoining_event',
                'organization_command_receipt', 'organization_business_actor')
DELETIONS = ('user_role', 'role_permission', 'permission_scope', 'user_session')


def hash_bytes(value):
    return hashlib.sha256(value).hexdigest()


def attest_seed(actual, expected):
    assert isinstance(actual, bytes) and re.fullmatch(r'[a-f0-9]{64}', expected)
    normalized = actual.replace(b'\r\n', b'\n')
    assert hash_bytes(normalized) == expected, 'Only the exact original CRLF translation is accepted'
    return dict(actualSha256=hash_bytes(actual), normalizedSha256=hash_bytes(normalized),
                originalExpectedSha256=expected, normalization='CRLF_TO_LF_ONLY')


def runtime_contract():
    """Source-defined operations; live schemas are audited, never used to infer grants."""
    rights = native_runtime_contract()
    from control_columns import CONTROL_COMPANY_COLUMNS
    from probation_columns import PROBATION_COMPANY_COLUMNS
    for table, operations in CONTROL_COMPANY_COLUMNS['hrms_company_employee'].items():
        for operation, columns in operations.items():
            target = rights.setdefault(table, {}).setdefault(operation, [])
            target.extend(column for column in columns if column not in target)
    additions = {
        # Actual current TEAM delegation traverses canonical manager assignments
        # in common::client_data_scope, in addition to the invoker org ID read.
        'management_assignment': deepcopy(PROBATION_COMPANY_COLUMNS['hrms_company_employee']['management_assignment']),
        'role_permission': {'select': ['role_id', 'permission_id', 'created_at'],
                            'insert': ['role_id', 'permission_id', 'created_at']},
        'permission_scope': {'select': 'id tenant_id role_id resource action scope_type created_at'.split(),
                             'insert': 'id tenant_id role_id resource action scope_type created_at'.split()},
        'user_role': {'select': ['user_id', 'role_id', 'assigned_at'],
                      'insert': ['user_id', 'role_id', 'assigned_at']},
        'permission': {'select': 'id resource action module_id description created_at updated_at'.split()},
        'user_session': {'select': ['user_id']},
    }
    for table, operations in additions.items():
        for operation, columns in operations.items():
            target = rights.setdefault(table, {}).setdefault(operation, [])
            target.extend(column for column in columns if column not in target)
    return deepcopy(rights), DELETIONS


def seed_sql(schema, tenant, reviewer, payroll_module, ids, role, database):
    for value in (tenant, reviewer, payroll_module, *ids.values()):
        uid(value)
    assert set(ids) == set(NEW_IDS) and len(set(ids.values())) == len(ids)
    statements = ['BEGIN', f'SET LOCAL search_path={identifier(schema)}',
                  f"INSERT INTO role(id,tenant_id,name,is_system_role) VALUES('{ids['auxiliaryRole']}','{tenant}','Explicit synthetic current controls authority',false)",
                  f"INSERT INTO role(id,tenant_id,name,is_system_role) VALUES('{ids['builtinRole']}','{tenant}','Synthetic immutable built-in identity',true)",
                  f"INSERT INTO user_role(user_id,role_id) VALUES('{reviewer}','{ids['auxiliaryRole']}')"]
    for action in ('read', 'manage', 'code_configure', 'code_override'):
        statements.extend([
            f"INSERT INTO role_permission(role_id,permission_id) SELECT '{ids['auxiliaryRole']}',id FROM permission WHERE resource='employee' AND action='{action}'",
            f"INSERT INTO permission_scope(id,tenant_id,role_id,resource,action,scope_type) VALUES(gen_random_uuid(),'{tenant}','{ids['auxiliaryRole']}','employee','{action}','ALL')",
        ])
    for key in ('targetUser', 'secondAdmin'):
        statements.append(f'''INSERT INTO "user"(id,tenant_id,username,email,password_hash,is_active,is_deleted,must_change_password) VALUES('{ids[key]}','{tenant}','controls-{key}-{ids[key]}','{key}@example.invalid','synthetic-unused',true,false,false)''')
    # The current employee create service requires an active linked login to
    # retain an active role even before the reviewed assignment test runs.
    statements.append(f"INSERT INTO user_role(user_id,role_id) VALUES('{ids['targetUser']}','{ids['builtinRole']}')")
    # This intentionally malformed catalogue ownership is a negative fixture
    # input, never a runtime permission insertion or entitlement expansion.
    statements.extend([
        f"INSERT INTO permission(id,resource,action,module_id) VALUES('{ids['foreignPermission']}','employee','read','{payroll_module}')",
        f'CREATE ROLE {identifier(role)} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS',
        f'GRANT CONNECT ON DATABASE {identifier(database)} TO {identifier(role)}',
        f'GRANT USAGE ON SCHEMA {identifier(schema)} TO {identifier(role)}',
    ])
    rights, deletions = runtime_contract()
    for table, operations in rights.items():
        for operation, columns in operations.items():
            assert operation in ('select', 'insert', 'update') and columns
            statements.append(f'GRANT {operation.upper()} ({",".join(identifier(c) for c in columns)}) ON {identifier(schema)}.{identifier(table)} TO {identifier(role)}')
    for table in deletions:
        statements.append(f'GRANT DELETE ON {identifier(schema)}.{identifier(table)} TO {identifier(role)}')
    statements.append(f'GRANT USAGE ON SEQUENCE {identifier(schema)}.company_event_outbox_source_position_seq TO {identifier(role)}')
    return ';\n'.join([*statements, 'COMMIT']) + ';\n'


def write_new_seed(path, sql):
    with path.open('xb') as handle:
        handle.write(sql.encode('utf-8'))
    return hash_bytes(path.read_bytes())


def validate_records(manifest_path, target_path, original_path, witness_path,
                     manifest, target, original, witness_target, witness):
    validate_native_inputs(manifest_path, target_path, manifest, target)
    root = manifest_path.parent
    assert target_path.parent.name == TARGET_DIRECTORY
    assert original_path == target_path.parent / 'probation-admission.json'
    assert original['kind'] == witness['kind'] == 'owned-probation-admission-native-v1'
    assert Path(original['sourceManifest']) == manifest_path
    assert Path(original['targetReceipt']) == target_path
    assert original['targetMigrationSha256'] == target['migrationReceiptSha256']
    assert witness_path.parent.parent == root
    assert re.fullmatch(r'fullchain-[a-f0-9]{32}', witness_path.parent.name)
    witness_target_path = witness_path.parent / 'receipt.json'
    assert witness_path == witness_target_path.parent / 'probation-admission.json'
    validate_native_inputs(manifest_path, witness_target_path, manifest, witness_target)
    assert Path(witness['sourceManifest']) == manifest_path
    assert Path(witness['targetReceipt']) == witness_target_path
    assert witness['targetMigrationSha256'] == witness_target['migrationReceiptSha256']
    assert target['tenant'] != witness_target['tenant'] and target['schema'] != witness_target['schema']
    assert target['tenantReceipts'] == witness_target['tenantReceipts']
    for receipt, directory in ((original, TARGET_DIRECTORY), (witness, witness_path.parent.name)):
        assert receipt['runtimeRole'] == 'probation_admission_native_' + directory.removeprefix('fullchain-')[:16]
        for key in NATIVE_IDS:
            uid(receipt[key])
        assert len({receipt[key] for key in NATIVE_IDS}) == len(NATIVE_IDS)


def witness_snapshot_sql(schema):
    # Immutable synthetic business evidence only: never user credentials/sessions.
    tables = ('employee', 'employee_code_policy', 'employee_code_audit', 'employee_create_receipt',
              'probation_policy_version', 'probation_admission', 'probation_admission_review',
              'probation_case_revision', 'probation_outcome_event', 'prejoining_event')
    values = []
    for table in tables:
        values.extend((f"'{table}'", f"(SELECT COALESCE(jsonb_agg(to_jsonb(t) ORDER BY to_jsonb(t)::text),'[]'::jsonb) FROM {identifier(schema)}.{identifier(table)} t)"))
    # This exact fixture's immutable original snapshot uses Asia/Calcutta.
    # Fix the transaction zone rather than rely on psql/SQLx session defaults;
    # retain every timestamp and the full JSON representation unchanged.
    return ("BEGIN READ ONLY;SET LOCAL TIME ZONE 'Asia/Calcutta';"
            + 'SELECT jsonb_build_object(' + ','.join(values) + ');COMMIT;')


def validate_witness_attempt(path, witness_path, witness, artifact, fixture_hash):
    prefix, suffix = 'probation-admission-attempt-', '.json'
    assert path.parent == witness_path.parent and path.name.startswith(prefix) and path.name.endswith(suffix)
    uid(path.name[len(prefix):-len(suffix)])
    assert artifact['attemptId'] == path.name[len(prefix):-len(suffix)]
    assert artifact['kind'] == 'owned-probation-admission-acceptance-v1' and artifact['result'] == 'GREEN'
    # Rust canonicalize emits the Windows extended-length spelling of this same
    # already canonical file; it is not a second accepted destination.
    actual_fixture = Path(artifact['fixture']).as_posix().removeprefix('//?/')
    assert actual_fixture == witness_path.as_posix().removeprefix('//?/')
    assert artifact['fixtureSha256'] == fixture_hash
    assert artifact['target']['migrationReceiptSha256'] == witness['targetMigrationSha256']


def setup_review(target, original, pinned_files, modules, ids, role):
    assert set(modules) == {'EMPLOYEE', 'PAYROLL'}
    for value in modules.values():
        uid(value)
    assert modules['EMPLOYEE'] != modules['PAYROLL']
    rights, deletes = runtime_contract()
    sql = seed_sql(target['schema'], target['tenant'], original['reviewer'], modules['PAYROLL'],
                   ids, role, target['database'])
    record = dict(kind='owned-employee-controls-setup-review-v1',
                  pinnedFiles={str(path): digest for path, digest in pinned_files.items()},
                  schema=target['schema'], tenant=target['tenant'], database=target['database'],
                  modules=modules, ids=ids, runtimeRole=role, runtimeContract=rights,
                  runtimeDeletes=list(deletes), sqlSha256=hash_bytes(sql.encode('utf-8')))
    return record, sql


def verify_chain(fixture, manifest, target):
    schema, tenant = target['schema'], target['tenant']
    assert Path(fixture.success('SHOW data_directory')).resolve(strict=True) == Path(manifest['data']).resolve(strict=True)
    assert fixture.success(f'SELECT tenant_id::text FROM {identifier(schema)}.tenant_email_settings') == tenant
    assert fixture.success(f'SELECT count(*) FROM {identifier(schema)}.databasechangelog') == str(target['tenantReceipts'])
    assert fixture.migration_receipt_digest(schema) == target['migrationReceiptSha256']
    assert fixture.success(f"SELECT count(*) FROM {identifier(schema)}.databasechangelog WHERE id='{ADMISSION_MIGRATION}'") == '1'
    assert fixture.success(f"SELECT count(*) FROM kabipay_ops.tenant_database WHERE tenant_id='{tenant}' AND db_name='{target['database']}' AND schema_name='{schema}'") == '1'
    return fixture.success(f"SELECT md5sum FROM {identifier(schema)}.databasechangelog WHERE id='{ADMISSION_MIGRATION}'")


def verify_original_setup(fixture, schema, tenant, original):
    for table in EMPTY_TABLES:
        assert fixture.success(f'SELECT count(*) FROM {identifier(schema)}.{identifier(table)}') == '0', 'Refuse consumed controls target'
    assert fixture.success(f'SELECT count(*) FROM {identifier(schema)}."user"') == str(len(NATIVE_ACTORS))
    for actor, permissions in NATIVE_ACTORS.items():
        user, role = original[actor], original[actor + 'Role']
        assert fixture.success(f"SELECT count(*) FROM {schema}.\"user\" WHERE tenant_id='{tenant}' AND id='{user}' AND is_active AND NOT is_deleted AND NOT must_change_password") == '1'
        actual = json.loads(fixture.success(f"SELECT COALESCE(jsonb_agg(jsonb_build_array(p.resource,p.action,ps.scope_type) ORDER BY p.resource,p.action),'[]'::jsonb) FROM {schema}.user_role ur JOIN {schema}.role r ON r.id=ur.role_id AND r.tenant_id='{tenant}' AND NOT r.is_deleted JOIN {schema}.role_permission rp ON rp.role_id=r.id JOIN {schema}.permission p ON p.id=rp.permission_id JOIN {schema}.permission_scope ps ON ps.tenant_id=r.tenant_id AND ps.role_id=r.id AND ps.resource=p.resource AND ps.action=p.action WHERE ur.user_id='{user}' AND r.id='{role}'"))
        assert actual == [[resource, action, 'ALL'] for resource, action in sorted(permissions)], 'Original reviewed synthetic role changed'
    assert fixture.success(f'SELECT count(*) FROM {identifier(schema)}.user_role') == str(len(NATIVE_ACTORS)), 'Original role assignment set changed'
    admins = fixture.success(f"SELECT count(DISTINCT u.id) FROM {schema}.\"user\" u JOIN {schema}.user_role ur ON ur.user_id=u.id JOIN {schema}.role r ON r.id=ur.role_id AND r.tenant_id=u.tenant_id AND NOT r.is_deleted JOIN {schema}.role_permission rp ON rp.role_id=r.id JOIN {schema}.permission p ON p.id=rp.permission_id AND p.resource='role' AND p.action='manage' JOIN {schema}.permission_scope ps ON ps.tenant_id=r.tenant_id AND ps.role_id=r.id AND ps.resource=p.resource AND ps.action=p.action AND ps.scope_type='ALL' WHERE u.tenant_id='{tenant}' AND u.is_active AND NOT u.is_deleted AND NOT u.must_change_password")
    assert admins == '1', 'Require the sole reviewed role administrator'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('original_receipt')
    parser.add_argument('passed_witness_receipt')
    parser.add_argument('passed_witness_attempt')
    parser.add_argument('--checksum-proof', required=True,
                        help='Explicit per-schema current-source Liquibase checksum evidence')
    parser.add_argument('--apply', action='store_true')
    reviews = parser.add_mutually_exclusive_group()
    reviews.add_argument('--review-output', help='Write exact source-only SQL/profile review without a database connection')
    reviews.add_argument('--review-plan', help='Use identical approved SQL/identities/profile')
    parser.add_argument('--review-modules', help='Explicit EMPLOYEE/PAYROLL UUID object; apply verifies the actual catalogue')
    args = parser.parse_args()
    original_path, witness_path = [Path(value).resolve(strict=True) for value in (args.original_receipt, args.passed_witness_receipt)]
    original, witness = read(original_path), read(witness_path)
    manifest_path = Path(original['sourceManifest']).resolve(strict=True)
    target_path = Path(original['targetReceipt']).resolve(strict=True)
    witness_target_path = Path(witness['targetReceipt']).resolve(strict=True)
    manifest, target, witness_target = map(read, (manifest_path, target_path, witness_target_path))
    validate_records(manifest_path, target_path, original_path, witness_path,
                     manifest, target, original, witness_target, witness)
    for receipt, target_receipt in ((original, target_path), (witness, witness_target_path)):
        assert hash_bytes(manifest_path.read_bytes()) == receipt['manifestSha256']
        assert hash_bytes(target_receipt.read_bytes()) == receipt['targetReceiptSha256']
    seed_path = original_path.parent / 'probation-admission-seed.sql'
    attestation = attest_seed(seed_path.read_bytes(), original['runtimeContractSha256'])
    witness_acceptance_path = Path(args.passed_witness_attempt).resolve(strict=True)
    witness_acceptance = read(witness_acceptance_path)
    validate_witness_attempt(witness_acceptance_path, witness_path, witness, witness_acceptance, hash_bytes(witness_path.read_bytes()))
    pinned_files = {path: hash_bytes(path.read_bytes()) for path in
                    (manifest_path, target_path, original_path, seed_path, witness_path,
                     witness_target_path, witness_acceptance_path)}
    from verify_employee_controls_checksums import XML, validate_proof
    checksum_path = Path(args.checksum_proof).resolve(strict=True)
    checksum_inputs = {str(path): hash_bytes(path.read_bytes()) for path in
                       (manifest_path, original_path, witness_path, witness_acceptance_path,
                        target_path, witness_target_path)}
    checksum_proof = validate_proof(checksum_path, checksum_inputs,
                                    [target_path, witness_target_path], [target, witness_target])
    pinned_files[checksum_path] = hash_bytes(checksum_path.read_bytes())
    pinned_files.update({Path(path): digest for path, digest in checksum_proof['sourceFiles'].items()})
    directory = original_path.parent
    role = 'employee_controls_native_' + TARGET_DIRECTORY.removeprefix('fullchain-')[:16]
    reviewed = None
    review_path = None
    if args.review_output or args.review_plan:
        review_path = Path(args.review_output or args.review_plan).resolve()
        assert review_path.parent == (WORKSPACE / '.superpowers/sdd/configurable-controls-20261217').resolve(strict=True)
        assert review_path.name == 'employee-controls-setup-review.json'
    if args.review_output:
        assert not args.apply and args.review_modules, 'Review requires explicit public module IDs, without apply'
        assert not review_path.exists() and not review_path.with_suffix('.sql').exists()
        modules = json.loads(args.review_modules)
        ids = {name: str(uuid.uuid4()) for name in NEW_IDS}
        review, sql = setup_review(target, original, pinned_files, modules, ids, role)
        write_new_seed(review_path.with_suffix('.sql'), sql)
        with review_path.open('x', encoding='utf-8', newline='\n') as handle:
            json.dump(review, handle, indent=2)
        print('Source-only exact controls SQL/profile review:', review_path)
        return
    if args.review_plan:
        assert not args.review_modules, 'Apply modules come only from the approved review'
        reviewed = read(review_path)
        expected, review_sql = setup_review(target, original, pinned_files, reviewed['modules'], reviewed['ids'], role)
        assert reviewed == expected, 'Reviewed controls inputs or source profile changed'
        assert review_path.with_suffix('.sql').read_bytes() == review_sql.encode('utf-8')
    assert not args.apply or reviewed, 'Controls apply requires an exact source-reviewed plan'
    receipt_path = directory / 'employee-controls.json'
    sql_path = directory / 'employee-controls-seed.sql'
    attestation_path = directory / 'employee-controls-original-attestation.json'
    assert not any(path.exists() for path in (receipt_path, sql_path, attestation_path)), 'Never overwrite controls evidence'
    from owned_controls_fixture import ControlsFixture
    fixture = ControlsFixture(manifest_path, 'migration')
    for current, result in zip((target, witness_target), checksum_proof['targets']):
        assert verify_chain(fixture, manifest, current) == result['expectedChecksum'], 'Live target differs from its own current-source checksum'
    schema, tenant = target['schema'], target['tenant']
    verify_original_setup(fixture, schema, tenant, original)
    modules = json.loads(fixture.success("SELECT jsonb_object_agg(code,id) FROM kabipay_ops.module WHERE code IN ('EMPLOYEE','PAYROLL')"))
    assert set(modules) == {'EMPLOYEE', 'PAYROLL'}
    for value in modules.values():
        uid(value)
    if reviewed:
        assert modules == reviewed['modules'], 'Review module IDs differ from the actual current catalogue'
    assert fixture.success(f"SELECT count(*) FROM kabipay_ops.tenant_subscription WHERE tenant_id='{tenant}' AND status='ACTIVE' AND module_id<>'{modules['EMPLOYEE']}'") == '0'
    assert fixture.success(f"SELECT count(*) FROM kabipay_ops.organization_company WHERE tenant_id='{tenant}'") == '0'
    for action in ('read', 'manage', 'code_configure', 'code_override'):
        assert fixture.success(f"SELECT count(*) FROM {schema}.permission WHERE resource='employee' AND action='{action}' AND module_id='{modules['EMPLOYEE']}'") == '1'
    assert fixture.success(f"SELECT count(*) FROM pg_roles WHERE rolname='{role}'") == '0'
    ids = reviewed['ids'] if reviewed else {name: str(uuid.uuid4()) for name in NEW_IDS}
    sql = review_sql if reviewed else seed_sql(schema, tenant, original['reviewer'], modules['PAYROLL'], ids, role, target['database'])
    snapshot = json.loads(fixture.success(witness_snapshot_sql(witness_target['schema'])))
    print('Reviewable current controls setup:', sql_path)
    if not args.apply:
        print(sql)
        return
    seed_hash = write_new_seed(sql_path, sql)
    fixture.success(sql)
    assert json.loads(fixture.success(witness_snapshot_sql(witness_target['schema']))) == snapshot, 'Read-only witness changed'
    assert all(hash_bytes(path.read_bytes()) == digest for path, digest in pinned_files.items()), 'Original or witness artifacts changed'
    # Original files remain byte-identical throughout this append-only continuation.
    attestation.update(kind='owned-controls-original-attestation-v1', originalReceipt=str(original_path),
                       originalReceiptSha256=hash_bytes(original_path.read_bytes()), originalSeed=str(seed_path),
                       targetReceipt=str(target_path), targetReceiptSha256=hash_bytes(target_path.read_bytes()))
    with attestation_path.open('x', encoding='utf-8', newline='\n') as handle:
        json.dump(attestation, handle, indent=2)
    rights, deletions = runtime_contract()
    record = dict(kind='owned-employee-controls-current-v1', sourceManifest=str(manifest_path),
                  manifestSha256=hash_bytes(manifest_path.read_bytes()), targetReceipt=str(target_path),
                  targetReceiptSha256=hash_bytes(target_path.read_bytes()), originalReceipt=str(original_path),
                  originalReceiptSha256=hash_bytes(original_path.read_bytes()), originalAttestation=str(attestation_path),
                  originalAttestationSha256=hash_bytes(attestation_path.read_bytes()), seed=str(sql_path), seedSha256=seed_hash,
                  witnessReceipt=str(witness_path), witnessReceiptSha256=hash_bytes(witness_path.read_bytes()),
                  witnessTargetReceipt=str(witness_target_path), witnessTargetReceiptSha256=hash_bytes(witness_target_path.read_bytes()),
                  witnessAcceptance=str(witness_acceptance_path), witnessAcceptanceSha256=hash_bytes(witness_acceptance_path.read_bytes()),
                  setupReview=str(review_path), setupReviewSha256=hash_bytes(review_path.read_bytes()),
                  currentSourceChecksumProof=str(checksum_path),
                  currentSourceChecksumProofSha256=hash_bytes(checksum_path.read_bytes()),
                  currentSourceXmlSha256=checksum_proof['sourceFiles'][str(XML)],
                  witnessSnapshot=snapshot, runtimeRole=role, runtimeContract=rights, runtimeDeletes=deletions,
                  reviewer=original['reviewer'], reviewerRole=original['reviewerRole'], policyAdmin=original['admin'],
                  importer=original['importer'], employeeModule=modules['EMPLOYEE'], payrollModule=modules['PAYROLL'], **ids)
    with receipt_path.open('x', encoding='utf-8', newline='\n') as handle:
        json.dump(record, handle, indent=2)
    print('Owned current controls fixture:', receipt_path)


if __name__ == '__main__':
    main()
