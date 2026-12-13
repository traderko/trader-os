"""tag name unique per type (근거 이름은 종류마다 따로 - 진입 '5m장기이평' · 청산 '5m장기이평' 둘 다 가능)

Revision ID: e7b3c9d1f4a6
Revises: c4e6a8b0d2f5
Create Date: 2026-12-13 21:00:00

"""
from typing import Sequence, Union

from alembic import op
import sqlalchemy as sa


revision: str = 'e7b3c9d1f4a6'
down_revision: Union[str, Sequence[str], None] = 'c4e6a8b0d2f5'
branch_labels: Union[str, Sequence[str], None] = None
depends_on: Union[str, Sequence[str], None] = None


def _sqlite() -> bool:
    return op.get_bind().dialect.name == "sqlite"


def upgrade() -> None:
    if _sqlite():
        # SQLite 는 이름 없는 UNIQUE(name) 을 뺄 수 없어 표를 새로 만들고 옮김 (id 그대로 - 거래에 붙은 근거 유지)
        op.execute("""CREATE TABLE trade_tags_new (
            id INTEGER NOT NULL,
            name VARCHAR,
            type VARCHAR(5) NOT NULL,
            created_at DATETIME,
            PRIMARY KEY (id),
            CONSTRAINT uq_trade_tags_name_type UNIQUE (name, type)
        )""")
        op.execute("INSERT INTO trade_tags_new (id, name, type, created_at) SELECT id, name, type, created_at FROM trade_tags")
        op.execute("DROP TABLE trade_tags")
        op.execute("ALTER TABLE trade_tags_new RENAME TO trade_tags")
    else:
        op.drop_constraint("trade_tags_name_key", "trade_tags", type_="unique")
        op.create_unique_constraint("uq_trade_tags_name_type", "trade_tags", ["name", "type"])


def downgrade() -> None:
    if _sqlite():
        op.execute("""CREATE TABLE trade_tags_old (
            id INTEGER NOT NULL,
            name VARCHAR,
            type VARCHAR(5) NOT NULL,
            created_at DATETIME,
            PRIMARY KEY (id),
            UNIQUE (name)
        )""")
        op.execute("INSERT OR IGNORE INTO trade_tags_old (id, name, type, created_at) "
                   "SELECT id, name, type, created_at FROM trade_tags ORDER BY id")
        op.execute("DROP TABLE trade_tags")
        op.execute("ALTER TABLE trade_tags_old RENAME TO trade_tags")
    else:
        op.drop_constraint("uq_trade_tags_name_type", "trade_tags", type_="unique")
        op.create_unique_constraint("trade_tags_name_key", "trade_tags", ["name"])
