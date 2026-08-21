from flask import Blueprint, Flask, Response, abort, jsonify, make_response, redirect, request, session

from models import Item, Order, User, UserEnvelope

app = Flask(__name__)
api = Blueprint("api", __name__, url_prefix="/api/v1")
admin = Blueprint("admin", __name__, url_prefix="/admin")
inner = Blueprint("inner", __name__, url_prefix="/inner")

DYNAMIC_PREFIX = "/dynamic"


@app.before_request
def logging_hook():
    request.headers.get("X-Request-Id")
    return None


@app.before_request
def login_required():
    if not session.get("user"):
        return redirect("/login")


@api.before_request
def api_key_guard():
    if not request.headers.get("X-API-Key"):
        return jsonify({"error": "forbidden"}), 403


@admin.before_request
def audit_hook():
    return None


@app.route("/health")
def health():
    return "", 204


@api.route("/users", methods=["GET"])
def list_users():
    """List all users, optionally limited."""
    limit = request.args.get("limit")
    trace_id = request.headers.get("x-trace-id")
    response = jsonify([{"id": "u_123", "limit": limit}])
    response.headers["X-Trace-ID"] = trace_id or "missing"
    return response


@api.route("/users", methods=["POST"])
def create_user():
    body = request.get_json()
    session = request.cookies.get("session")
    return jsonify({"id": "u_456", "name": body["name"], "session": session}), 201


@api.route("/users/<user_id>", methods=["GET"])
def get_user(user_id: str):
    """Fetch a single user by id.

    Returns 404 when the user does not exist.
    """
    if user_id == "missing":
        abort(404)
    return make_response(jsonify({"id": user_id, "name": "Ada"}), 200)


@api.route("/users/<user_id>", methods=["DELETE"])
def delete_user(user_id: str):
    request.view_args["user_id"]
    return Response(status=204)


@api.route("/uploads", methods=["POST"])
def upload():
    file = request.files["file"]
    form_name = request.form["name"]
    return {"file": file.filename, "name": form_name}, 202, {"X-Fixture": "flask"}


@api.route("/legacy")
def legacy():
    return redirect("/api/v1/users", code=302)


@app.route(DYNAMIC_PREFIX)
def dynamic_route():
    return "", 204


@api.route("/search", methods=["POST"])
def search():
    payload: dict = request.json
    limit = request.args["limit"]
    name = request.form.get("name")
    return jsonify({"query": payload, "limit": limit, "name": name})


@admin.route("/stats")
def admin_stats():
    return jsonify({"users": 42})

@inner.route("/ping")
def inner_ping():
    return jsonify({"pong": True})


@api.route("/items/<item_id>", methods=["GET"])
def get_item(item_id: str):
    return jsonify(Item(sku=item_id, quantity=3))


@api.route("/orders/<order_id>", methods=["GET"])
def get_order(order_id: str):
    order = Order(id=order_id, item=Item(sku="sku_1", quantity=2), note=None)
    return jsonify(order)


@api.route("/users/all", methods=["GET"])
def list_all_users():
    return jsonify(
        [
            User(id="u_1", email="a@example.com"),
            User(id="u_2", email="b@example.com", nickname="bee"),
        ]
    )


@api.route("/profiles", methods=["POST"])
def update_profile() -> UserEnvelope:
    payload: UserEnvelope = request.get_json()
    return jsonify(payload)


def load_envelope() -> dict:
    return {}


@api.route("/envelope", methods=["GET"])
def envelope() -> UserEnvelope:
    return jsonify(load_envelope())


app.add_url_rule("/status", "status", health, methods=["GET"])
app.register_blueprint(api)
app.register_blueprint(api, url_prefix="/ignored")
app.register_blueprint(admin, url_prefix="/manage")
api.register_blueprint(inner, url_prefix="/nested")
