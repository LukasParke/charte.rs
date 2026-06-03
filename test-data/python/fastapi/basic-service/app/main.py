from typing import Annotated

from fastapi import APIRouter, Body, Cookie, Depends, FastAPI, Header, Path, Query
from fastapi.responses import JSONResponse, PlainTextResponse
from pydantic import BaseModel, Field


class CreateUserRequest(BaseModel):
    name: str = Field(min_length=1)
    email: str


class UserResponse(BaseModel):
    id: str
    name: str


def require_token(x_token: Annotated[str, Header()]) -> str:
    return x_token


router = APIRouter(
    prefix="/users",
    tags=["users"],
    dependencies=[Depends(require_token)],
    responses={401: {"description": "Unauthorized"}},
)


@router.get("/", response_model=list[UserResponse], summary="List users")
async def list_users(
    limit: Annotated[int, Query(ge=1, le=100)] = 25,
    session: Annotated[str | None, Cookie()] = None,
):
    return [UserResponse(id="u_123", name=session or f"limit={limit}")]


@router.post("/", response_model=UserResponse, status_code=201)
async def create_user(body: CreateUserRequest):
    return UserResponse(id="u_456", name=body.name)


@router.put("/{user_id}", response_model=UserResponse)
async def update_user(
    user_id: Annotated[str, Path(min_length=3)],
    patch: Annotated[dict, Body()],
    include: Annotated[str | None, Query()] = None,
):
    return UserResponse(id=user_id, name=patch.get("name", include or "unknown"))


@router.delete("/{user_id}", status_code=204, deprecated=True)
async def delete_user(user_id: str):
    return None


app = FastAPI(dependencies=[Depends(require_token)])
app.include_router(router, prefix="/api/v1", tags=["v1"])


@app.get("/health", response_class=PlainTextResponse)
async def health():
    return "ok"


@app.get("/raw-response")
async def raw_response():
    return JSONResponse({"ok": True}, status_code=202)
