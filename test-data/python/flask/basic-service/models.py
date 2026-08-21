"""Shared DTO models for the flask fixture: a dataclass chain and Pydantic models."""

from dataclasses import dataclass
from typing import Optional

from pydantic import BaseModel


@dataclass
class Item:
    sku: str
    quantity: int = 0


@dataclass
class Order:
    id: str
    item: Item
    note: Optional[str] = None


class User(BaseModel):
    id: str
    email: str
    nickname: Optional[str] = None


class UserEnvelope(BaseModel):
    user: User
    tags: list[str] = []
    comment: Optional[str] = None
