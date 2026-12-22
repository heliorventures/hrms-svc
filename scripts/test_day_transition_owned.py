"""Actual 0149 SQL guards on this run's explicitly owned loopback fixture only."""
import json
from pathlib import Path
import re
import subprocess
import sys
import time
import xml.etree.ElementTree as ET


def main():
    manifest_path = Path(sys.argv[1]).resolve(strict=True)
    manifest = json.loads(manifest_path.read_text(encoding='utf-8-sig'))
    root = Path(manifest['root']).resolve(strict=True)
    workspace = Path(__file__).resolve().parents[2]
    assert manifest['kind'] == 'owned-local-controls-fixture-v1'
    assert manifest_path.parent == root and root.parent == workspace / '.codex-tmp'
    assert re.fullmatch(r'controls-fixture-[a-f0-9]{32}', root.name)
    assert manifest['host'] == '127.0.0.1' and manifest['user'] == 'controls_fixture'
    database = manifest['databases']['leave']
    assert database == 'hrms_controls_leave_' + manifest['fixtureId'][:12]
    port = manifest['port']
    assert isinstance(port, int) and 1024 < port < 65536
    psql = Path('C:/Program Files/PostgreSQL/17/bin/psql.exe')
    arguments = [str(psql), '-X', '-w', '-q', '-v', 'ON_ERROR_STOP=1', '-h', manifest['host'],
                 '-p', str(port), '-U', manifest['user'], '-d', database, '-At']

    def execute(sql):
        return subprocess.run(arguments, input=sql, capture_output=True, text=True, check=False)

    def success(sql):
        result = execute(sql)
        assert result.returncode == 0, result.stderr
        return result.stdout.strip()

    assert success("SELECT current_database()||'|'||current_user||'|'||host(inet_server_addr())||'|'||inet_server_port()") == f'{database}|controls_fixture|127.0.0.1|{port}'
    schema = 'day_transition_owned_' + str(time.time_ns())
    tenant = '00000000-0000-0000-0000-000000000001'
    employee = '00000000-0000-0000-0000-000000000002'
    kind = '00000000-0000-0000-0000-000000000003'
    balance = '00000000-0000-0000-0000-000000000004'
    reservation = '00000000-0000-0000-0000-000000000005'
    posted = '00000000-0000-0000-0000-000000000006'
    scoped = lambda sql: f'SET search_path={schema};\n{sql}'
    success(f'CREATE SCHEMA {schema};' + scoped(f'''
        CREATE TABLE leave_balance(id uuid PRIMARY KEY,tenant_id uuid,employee_id uuid,leave_type_id uuid,year integer,
            entitled_days numeric(15,4),used_days numeric(15,4),pending_days numeric(15,4),carried_forward_days numeric(15,4),balance_days numeric(15,4));
        CREATE TABLE leave_request(id uuid PRIMARY KEY,days_requested numeric(15,4),status text);
        CREATE TABLE leave_accrual_reconciliation(id uuid PRIMARY KEY,tenant_id uuid,employee_id uuid,leave_type_id uuid,year integer,before_snapshot jsonb,after_snapshot jsonb,total_delta numeric);
        INSERT INTO leave_balance VALUES('{balance}','{tenant}','{employee}','{kind}',2026,0.8,0,0,0,0.8),
            ('{reservation}','{tenant}','{employee}','{kind}',2025,0.8,0,0.8,0,0),
            ('{posted}','{tenant}','{employee}','{kind}',2024,0.8,0,0,0,0.8);
        INSERT INTO leave_request VALUES('{reservation}',0.8,'PENDING');
    '''))
    xml = ET.parse(workspace / 'hrms-database/changelog/migrations/0149_day_quantity_policy/day_quantity_policy.xml')
    ns = {'l': 'http://www.liquibase.org/xml/ns/dbchangelog'}
    for sql in xml.getroot().findall('l:changeSet/l:sql', ns):
        success(scoped(sql.text.replace('${schema}', schema)))

    def denied(sql, message):
        result = execute(scoped('BEGIN;' + sql + ';ROLLBACK;'))
        assert result.returncode != 0, 'unsafe operation unexpectedly succeeded'
        assert message in result.stderr, result.stderr

    denied(f"UPDATE leave_balance SET entitled_days=1.8,balance_days=1.8 WHERE id='{balance}'", 'Legacy fractional balance')
    denied(f"UPDATE leave_balance SET entitled_days=0.5,balance_days=0.5 WHERE id='{balance}'", 'Legacy fractional balance')
    denied("INSERT INTO leave_request VALUES(gen_random_uuid(),0.25,'PENDING')", 'whole or half days')
    # Legacy cancellations remain possible without rewriting the original day evidence.
    success(scoped(f"UPDATE leave_request SET status='CANCELLED' WHERE id='{reservation}'; UPDATE leave_balance SET pending_days=0,balance_days=0.8 WHERE id='{reservation}'"))
    before = json.dumps(dict(entitled='0.8',carried='0',used='0',pending='0',available='0.8'))
    after = json.dumps(dict(entitled='0.5',carried='0',used='0',pending='0',available='0.5'))
    values = f"gen_random_uuid(),'{tenant}','{balance}','{employee}','{kind}',2026,gen_random_uuid(),gen_random_uuid(),'Reviewed unused opening','{before}','{after}','{{}}'"
    success(scoped(f"INSERT INTO leave_day_transition(id,tenant_id,balance_id,employee_id,leave_type_id,year,request_id,actor_id,reason,before_snapshot,after_snapshot,reviewed_snapshot) VALUES({values}); UPDATE leave_balance SET entitled_days=0.5,balance_days=0.5 WHERE id='{balance}'"))
    denied('UPDATE leave_day_transition SET reason=\'changed\'', 'immutable')
    denied('DELETE FROM leave_day_transition', 'immutable')
    posted_before = json.dumps(dict(balanceId=posted, balance=json.loads(before)))
    posted_after = json.dumps(dict(balanceId=posted, balance=json.loads(after)))
    success(scoped(f"BEGIN; INSERT INTO leave_accrual_reconciliation VALUES(gen_random_uuid(),'{tenant}','{employee}','{kind}',2024,'{posted_before}','{posted_after}',-0.3); UPDATE leave_balance SET entitled_days=0.5,balance_days=0.5 WHERE id='{posted}'; COMMIT;"))
    assert success(scoped(f"SELECT balance_days FROM leave_balance WHERE id='{balance}'")) == '0.5000'
    print('Actual 0149 guards passed: fractional insert/write rejection, exact legacy cancellation, audited transition and immutable evidence.')
    print(f'Owned fixture retained: {schema}')


if __name__ == '__main__':
    main()
