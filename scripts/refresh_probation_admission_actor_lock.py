"""One reviewed fixture-only role UPDATE(id) delta; original evidence is immutable."""
import argparse
import hashlib
import json
from pathlib import Path
import re

from prepare_organization_employee_owned import (
    ADMISSION_MIGRATION, identifier, native_runtime_contract, read,
    validate_native_inputs, write_seed_sql,
)

TARGET_DIRECTORY = 'fullchain-77c2533ce1884472ba35cb7088416b28'
DELTA = {'role': {'update': ['id']}}
ZERO_TABLES = ('employee', 'employee_code_policy', 'employee_code_audit',
               'employee_create_receipt', 'probation_policy_version', 'probation_admission',
               'probation_admission_review', 'probation_case_revision', 'prejoining_event')


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def expected_contract(corrected):
    rights = native_runtime_contract()
    assert rights['role']['update'] == ['id'], 'Only the declared actor lock is reviewed'
    if not corrected:
        del rights['role']['update']
    return rights


def delta_sql(schema, role):
    return f'BEGIN;\nGRANT UPDATE ("id") ON {identifier(schema)}."role" TO {identifier(role)};\nCOMMIT;\n'


def assert_privileges(fixture, schema, role, corrected):
    """Audit effective privileges; never derive or generate grants from live columns."""
    rights = expected_contract(corrected)
    rows = json.loads(fixture.success(f"""SELECT COALESCE(jsonb_agg(jsonb_build_array(c.relname,a.attname,
      has_column_privilege('{role}',c.oid,a.attnum,'SELECT'),
      has_column_privilege('{role}',c.oid,a.attnum,'INSERT'),
      has_column_privilege('{role}',c.oid,a.attnum,'UPDATE')) ORDER BY c.relname,a.attnum),'[]'::jsonb)
      FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
      JOIN pg_attribute a ON a.attrelid=c.oid AND a.attnum>0 AND NOT a.attisdropped
      WHERE n.nspname='{schema}' AND c.relkind IN ('r','p','v','m','f')"""))
    seen = set()
    for table, column, *allowed in rows:
        for operation, actual in zip(('select', 'insert', 'update'), allowed):
            expected = column in rights.get(table, {}).get(operation, ())
            assert actual == expected, f'Unexpected declared privilege boundary: {table}.{column} {operation}'
            if expected:
                seen.add((table, operation, column))
    declared = {(table, operation, column) for table, operations in rights.items()
                for operation, columns in operations.items() for column in columns}
    assert seen == declared, 'Every declared column must exist and match'
    assert fixture.success(f"""SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
      WHERE n.nspname='{schema}' AND c.relkind IN ('r','p','v','m','f')
      AND (has_table_privilege('{role}',c.oid,'DELETE') OR has_table_privilege('{role}',c.oid,'TRUNCATE')
      OR has_table_privilege('{role}',c.oid,'TRIGGER') OR has_table_privilege('{role}',c.oid,'REFERENCES'))""") == '0'
    assert fixture.success(f"SELECT has_sequence_privilege('{role}','{schema}.company_event_outbox_source_position_seq','USAGE') AND NOT has_sequence_privilege('{role}','{schema}.company_event_outbox_source_position_seq','UPDATE')") == 't'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('receipt')
    parser.add_argument('--receipt-sha256', required=True)
    parser.add_argument('--seed-sha256', required=True)
    parser.add_argument('--apply', action='store_true')
    args = parser.parse_args()
    for value in (args.receipt_sha256, args.seed_sha256):
        assert re.fullmatch('[a-f0-9]{64}', value)
    source = Path(args.receipt).resolve(strict=True)
    assert source.name == 'probation-admission.json' and source.parent.name == TARGET_DIRECTORY
    assert digest(source) == args.receipt_sha256, 'Pinned original receipt changed'
    record = read(source)
    assert record['kind'] == 'owned-probation-admission-native-v1'
    manifest_path = Path(record['sourceManifest']).resolve(strict=True)
    target_path = Path(record['targetReceipt']).resolve(strict=True)
    manifest, target = read(manifest_path), read(target_path)
    validate_native_inputs(manifest_path, target_path, manifest, target)
    assert target_path.parent == source.parent
    assert digest(manifest_path) == record['manifestSha256']
    assert digest(target_path) == record['targetReceiptSha256']
    assert target['migrationReceiptSha256'] == record['targetMigrationSha256']
    seed = source.parent / 'probation-admission-seed.sql'
    assert digest(seed) == args.seed_sha256 == record['runtimeContractSha256']
    role = record['runtimeRole']
    assert role == 'probation_admission_native_' + TARGET_DIRECTORY.removeprefix('fullchain-')[:16]
    sql_path = source.parent / 'probation-admission-actor-lock.sql'
    output = source.parent / 'probation-admission-actor-lock.json'
    assert not sql_path.exists() and not output.exists(), 'Never overwrite a retained delta'
    from owned_controls_fixture import ControlsFixture
    fixture = ControlsFixture(manifest_path, 'migration')
    assert Path(fixture.success('SHOW data_directory')).resolve(strict=True) == Path(manifest['data']).resolve(strict=True)
    schema, tenant = target['schema'], target['tenant']
    assert fixture.success(f'SELECT tenant_id::text FROM {schema}.tenant_email_settings') == tenant
    assert fixture.success(f'SELECT count(*) FROM {schema}.databasechangelog') == str(target['tenantReceipts'])
    assert fixture.migration_receipt_digest(schema) == target['migrationReceiptSha256']
    assert fixture.success(f"SELECT count(*) FROM {schema}.databasechangelog WHERE id='{ADMISSION_MIGRATION}'") == '1'
    assert fixture.success(f"SELECT count(*) FROM kabipay_ops.tenant_database WHERE tenant_id='{tenant}' AND db_name='{target['database']}' AND schema_name='{schema}'") == '1'
    assert fixture.success(f"SELECT rolcanlogin AND NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolinherit AND NOT rolreplication AND NOT rolbypassrls FROM pg_roles WHERE rolname='{role}'") == 't'
    assert fixture.success(f"SELECT count(*) FROM pg_auth_members WHERE member=(SELECT oid FROM pg_roles WHERE rolname='{role}')") == '0'
    for table in ZERO_TABLES:
        assert fixture.success(f'SELECT count(*) FROM {schema}.{table}') == '0', 'Refuse business-consumed target'
    assert_privileges(fixture, schema, role, False)
    sql = delta_sql(schema, role)
    print('Reviewed role actor-lock delta:', sql_path)
    if not args.apply:
        print(sql)
        return
    sql_hash = write_seed_sql(sql_path, sql)
    fixture.success(sql)
    assert_privileges(fixture, schema, role, True)
    for table in ZERO_TABLES:
        assert fixture.success(f'SELECT count(*) FROM {schema}.{table}') == '0'
    evidence = dict(kind='owned-probation-actor-lock-delta-v1', sourceReceipt=str(source),
                    sourceReceiptSha256=args.receipt_sha256, sourceSeedSha256=args.seed_sha256,
                    targetReceipt=str(target_path), targetReceiptSha256=digest(target_path),
                    migrationReceiptSha256=target['migrationReceiptSha256'], schema=schema,
                    tenant=tenant, runtimeRole=role, delta=DELTA, sql=str(sql_path), sqlSha256=sql_hash,
                    correctedContractSha256=hashlib.sha256(json.dumps(expected_contract(True), sort_keys=True).encode()).hexdigest(),
                    postconditions='exact declared privilege audit and zero business counts')
    with output.open('x', encoding='utf-8', newline='\n') as handle:
        json.dump(evidence, handle, indent=2)
    print('Immutable actor-lock delta receipt:', output)


if __name__ == '__main__':
    main()
