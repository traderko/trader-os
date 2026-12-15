"""add trades.loss_aversion (손실회피 체크 답: ask · yes · no - services/la_answer.py)

Revision ID: a9d3e5f7b1c2
Revises: e7b3c9d1f4a6
Create Date: 2026-12-15 12:00:00.000000

"""
from typing import Sequence, Union

from alembic import op
import sqlalchemy as sa


revision: str = 'a9d3e5f7b1c2'
down_revision: Union[str, Sequence[str], None] = 'e7b3c9d1f4a6'
branch_labels: Union[str, Sequence[str], None] = None
depends_on: Union[str, Sequence[str], None] = None


def upgrade() -> None:
    cols = {c["name"] for c in sa.inspect(op.get_bind()).get_columns("trades")}
    if "loss_aversion" not in cols:
        with op.batch_alter_table("trades") as b:
            b.add_column(sa.Column("loss_aversion", sa.String(), nullable=True))


def downgrade() -> None:
    with op.batch_alter_table("trades") as b:
        b.drop_column("loss_aversion")
