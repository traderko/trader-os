"""add account label (계좌 이름 - 숫자 대신 알아보기 쉽게)

Revision ID: c4e6a8b0d2f5
Revises: b8d2e4f6a1c3
Create Date: 2026-12-08 19:50:00

"""
from typing import Sequence, Union

from alembic import op
import sqlalchemy as sa


revision: str = 'c4e6a8b0d2f5'
down_revision: Union[str, Sequence[str], None] = 'b8d2e4f6a1c3'
branch_labels: Union[str, Sequence[str], None] = None
depends_on: Union[str, Sequence[str], None] = None


def upgrade() -> None:
    op.add_column('accounts', sa.Column('label', sa.String(), nullable=True))


def downgrade() -> None:
    with op.batch_alter_table('accounts') as b:
        b.drop_column('label')
