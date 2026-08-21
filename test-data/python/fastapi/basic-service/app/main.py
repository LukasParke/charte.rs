from typing import Annotated

from fastapi import (
    APIRouter,
    Body,
    Cookie,
    Depends,
    FastAPI,
    Header,
    Path,
    Query,
    Security,
)
from fastapi.security import APIKeyHeader, OAuth2PasswordBearer
from fastapi.responses import JSONResponse, PlainTextResponse
from pydantic import BaseModel, Field


class CreateUserRequest(BaseModel):
    name: str = Field(min_length=1, max_length=64)
    email: str = Field(regex="^[^@]+@[^@]+$")
    age: int = Field(gt=0, le=150)


class UserResponse(BaseModel):
    id: str
    name: str


def require_token(x_token: Annotated[str, Header()]) -> str:
    return x_token


oauth2_scheme = OAuth2PasswordBearer(tokenUrl="/token")
api_key_header = APIKeyHeader(name="X-API-Key")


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
    """List all known users.

    The result is capped by `limit`.
    """
    return [UserResponse(id="u_123", name=session or f"limit={limit}")]


@router.post("/", response_model=UserResponse, status_code=201)
async def create_user(body: CreateUserRequest):
    """Create a new user."""
    return UserResponse(id="u_456", name=body.name)


@router.put("/{user_id}", response_model=UserResponse)
async def update_user(
    user_id: Annotated[str, Path(min_length=3)],
    patch: Annotated[dict, Body()],
    include: Annotated[str | None, Query()] = None,
):
    return UserResponse(id=user_id, name=patch.get("name", include or "unknown"))


@router.get("/search", tags=["search"], response_model=list[UserResponse])
async def search_users(q: Annotated[str, Query(min_length=2)]):
    return [UserResponse(id="u_789", name=q)]


@app.get("/maybe-user", response_model=UserResponse | None)
async def maybe_user(include: str | None = None, user: str = Depends(require_token)):
    if include is None:
        return None


@router.get(
    "/admin",
    response_model=UserResponse,
    dependencies=[Depends(require_token), Depends(oauth2_scheme)],
)
async def admin_user(user: str = Depends(oauth2_scheme)):
    return UserResponse(id="u_admin", name=user)


@router.get("/profile", response_model=UserResponse)
async def read_profile(token: str = Depends(Security(oauth2_scheme))):
    return UserResponse(id="u_prof", name=token or "anonymous")


@app.post("/api-keys/rotate")
async def rotate_api_key(api_key: str = Depends(api_key_header)):
    return {"rotated": bool(api_key)}


@app.get(f"/files/{name}")
async def read_file(name: str):
    return {"name": name}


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
