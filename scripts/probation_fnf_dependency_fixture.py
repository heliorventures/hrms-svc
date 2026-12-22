"""Complete exact frozen0153 SQL on retained synthetic Leave schema; no receipts forged."""
import json
from pathlib import Path
import re
import sys
import xml.etree.ElementTree as ET
from owned_controls_fixture import ControlsFixture

source=Path(sys.argv[1]).resolve(strict=True)
receipt=json.loads(source.read_text(encoding='utf-8-sig'))
m=json.loads(Path(receipt['sourceManifest']).read_text(encoding='utf-8-sig'))
fixture=ControlsFixture(receipt['sourceManifest'],'leave')
assert receipt['kind']=='owned-controls-fullchain-v1' and receipt['domain']=='leave'
assert source.parent.parent==Path(m['root']).resolve()
assert receipt['database']==m['databases']['leave']
schema=receipt['schema']
assert schema=='controls_chain_1797468273946077900'
assert receipt['tenant']=='ef60c19c-5dfe-4c21-8470-f6338aa0315b'
column=json.loads(fixture.success(f"SELECT row_to_json(c)::text FROM (SELECT numeric_precision,numeric_scale,is_nullable,column_default FROM information_schema.columns WHERE table_schema='{schema}' AND table_name='leave_balance' AND column_name='encashed_days') c"))
assert column['numeric_precision']==10 and column['numeric_scale']==2 and column['is_nullable']=='NO'
assert re.fullmatch(r"'?0(?:\.0+)?'?(?:::numeric)?",column['column_default'])
checks=fixture.success(f"SELECT string_agg(pg_get_constraintdef(oid),' ') FROM pg_constraint WHERE conrelid='{schema}.leave_balance'::regclass AND contype='c'")
normal=re.sub(r'\s|::numeric|\(|\)','',checks)
assert 'encashed_days>=0' in normal and 'modencashed_days,0.5=0' in normal
path=fixture.workspace/'hrms-database/changelog/migrations/0153_fnf_statement/fnf_statement.xml'
ns={'l':'http://www.liquibase.org/xml/ns/dbchangelog'}
changes=ET.parse(path).getroot().findall('l:changeSet',ns)
assert len(changes)==7 and changes[0].attrib['id']=='0153-001-leave-encashment-balance'
statements=[]
for index,change in enumerate(changes[1:],2):
    assert change.attrib['id'].startswith(f'0153-{index:03d}-')
    assert all(child.tag.rsplit('}',1)[-1]=='sql' for child in change)
    statements.extend(sql.text for sql in change.findall('l:sql',ns))
body='\n'.join(statements).replace('${schema}',schema)
for table in re.findall(r'CREATE TABLE "'+schema+r'"\.([a-z_]+)',body):
    assert fixture.success(f"SELECT to_regclass('{schema}.{table}') IS NULL")=='t',table
fixture.success('BEGIN;\n'+body+'\nCOMMIT;')
print(f'Applied exact0153-002..007 SQL in owned {schema}; prior balance001 verified; no Liquibase receipt created.')
