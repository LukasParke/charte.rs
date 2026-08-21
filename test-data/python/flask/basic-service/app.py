from flask import Blueprint, Flask, Response, abort, jsonify, make_response, redirect, request

app = Flask(__name__)
api = Blueprint("api", __name__, url_prefix="/api/v1")
admin = Blueprint("admin", __name__, url_prefix="/admin")

DYNAMIC_PREFIX = "/dynamic"


@app.route("/health")
def health():
    return "", 204


@api.route("/users", methods=["GET"])
def list_users():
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


app.add_url_rule("/status", "status", health, methods=["GET"])
app.register_blueprint(api)
app.register_blueprint(admin, url_prefix="/manage")
