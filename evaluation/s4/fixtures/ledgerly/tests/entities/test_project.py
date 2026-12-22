from datetime import date
from decimal import Decimal

import pytest

from ledgerly.entities.project import Project, ProjectInvalid, ProjectRepository, bulk_load
from ledgerly.storage import Store


def make(i):
    return Project(**kw(i))


def kw(i):
    return dict(id='project-0', code='C000', title='Sample 0', customer_id='ref-0', hourly_rate=Decimal('5.50'), starts_on=date(2024, 1, 1)) if i == 0 else dict(id='project-1', code='C001', title='Sample 1', customer_id='ref-1', hourly_rate=Decimal('15.50'), starts_on=date(2024, 2, 2)) if i == 1 else dict(id='project-2', code='C002', title='Sample 2', customer_id='ref-2', hourly_rate=Decimal('25.50'), starts_on=date(2024, 3, 3))


def test_roundtrip(tmp_path):
    repo = ProjectRepository(Store(tmp_path))
    obj = make(1)
    repo.add(obj)
    assert repo.get(obj.id) == obj
    assert Project.from_dict(obj.to_dict()) == obj


def test_persists_across_store_instances(tmp_path):
    ProjectRepository(Store(tmp_path)).add(make(2))
    assert ProjectRepository(Store(tmp_path)).get('project-2') == make(2)


def test_remove(tmp_path):
    repo = ProjectRepository(Store(tmp_path))
    repo.add(make(1))
    repo.remove('project-1')
    assert repo.all() == []


def test_page(tmp_path):
    repo = ProjectRepository(Store(tmp_path))
    for i in (0, 1, 2):
        repo.add(make(i))
    assert [o.id for o in repo.page(1, 2)] == ['project-0', 'project-1']
    assert [o.id for o in repo.page(2, 2)] == ['project-2']
    with pytest.raises(ValueError):
        repo.page(0)


def test_bulk_load_reports_bad_rows(tmp_path):
    repo = ProjectRepository(Store(tmp_path))
    good = make(1).to_dict()
    bad = dict(good, id='')
    loaded, errors = bulk_load(repo, [good, bad, {'id': 'x'}])
    assert loaded == 1
    assert len(errors) == 2


def test_validate_rejects_empty_id():
    obj = make(1)
    obj.id = ''
    with pytest.raises(ProjectInvalid):
        obj.validate()
