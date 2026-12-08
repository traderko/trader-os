"""add account archived (계좌 보관 - 목록에서 숨기고 거래 기록은 남김)

Revision ID: b8d2e4f6a1c3
Revises: a5c7e9d1b3f2
Create Date: 2026-12-08 19:30:00

"""
from typing import Sequence, Union

from alembic import op
import sqlalchemy as sa


revision: str = 'b8d2e4f6a1c3'
down_revision: Union[str, Sequence[str], None] = 'a5c7e9d1b3f2'
branch_labels: Union[str, Sequence[str], None] = None
depends_on: Union[str, Sequence[str], None] = None


def upgrade() -> None:
    op.add_column('accounts', sa.Column('archived', sa.Boolean(), server_default=sa.false(), nullable=False))


def downgrade() -> None:
    with op.batch_alter_table('accounts') as b:
        b.drop_column('archived')
