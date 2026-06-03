package authmw

import (
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"encoding/base64"
	"encoding/json"
	"errors"
	"net/http"
	"strings"
	"time"
)

type contextKey string

const sessionTokenKey contextKey = "session-token"

const ReportPreviewClaim = "report:preview"

type Config struct {
	TokenValidator TokenValidator
	IgnoredPaths   []string
}

type ErrorEnvelope struct {
	Code      string `json:"code"`
	Message   string `json:"message"`
	Retryable bool   `json:"retryable,omitempty"`
}

type SessionToken struct {
	TenantID     string
	Organization string
	Region       string
	Subject      string
	Scopes       []string
	Authorities  []string
	ClientID     string
	ExpiresAt    time.Time
	JwtID        string
}

type TokenClaims struct {
	TenantID     string   `json:"tenantId"`
	Organization string   `json:"organization"`
	Region       string   `json:"region"`
	Subject      string   `json:"subject"`
	Scopes       []string `json:"scopes"`
	Authorities  []string `json:"authorities"`
	ClientID     string   `json:"clientId"`
	ExpiresAt    string   `json:"expiresAt"`
	JwtID        string   `json:"jwtId"`
}

type TokenValidator interface {
	Parse(rawToken string) (*SessionToken, error)
}

func NewRouter(_ Config) http.Handler {
	return nil
}

func AuthMiddleware(cfg Config) func(http.Handler) http.Handler {
	return func(next http.Handler) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if isIgnoredPath(r.URL.Path, cfg.IgnoredPaths) {
				next.ServeHTTP(w, r)
				return
			}

			rawToken := ExtractBearerToken(r)
			if rawToken == "" {
				w.WriteHeader(http.StatusUnauthorized)
				return
			}
			token, err := cfg.TokenValidator.Parse(rawToken)
			if err != nil {
				w.WriteHeader(http.StatusUnauthorized)
				return
			}
			next.ServeHTTP(w, r.WithContext(WithSessionToken(r.Context(), token)))
		})
	}
}

func AnonymousRoute() func(http.Handler) http.Handler {
	return func(next http.Handler) http.Handler {
		return next
	}
}

func RequireOAuthClaim(requiredClaim string) func(http.Handler) http.Handler {
	return func(next http.Handler) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			token := SessionTokenFromContext(r.Context())
			if token == nil {
				w.WriteHeader(http.StatusForbidden)
				return
			}
			if !hasClaim(token, requiredClaim) {
				w.WriteHeader(http.StatusForbidden)
				return
			}
			next.ServeHTTP(w, r)
		})
	}
}

func ValidateRequestSignature(secret []byte) func(http.Handler) http.Handler {
	return func(next http.Handler) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			signature := r.Header.Get("X-Request-Signature")
			timestamp := r.Header.Get("X-Request-Timestamp")
			if signature == "" || timestamp == "" {
				w.WriteHeader(http.StatusBadRequest)
				return
			}
			if !timestampFresh(timestamp, 15*time.Minute) {
				w.WriteHeader(http.StatusUnauthorized)
				return
			}
			canonical := r.Method + "\n" + r.URL.Path + "\n" + timestamp
			expected := hmac.New(sha256.New, secret)
			expected.Write([]byte(canonical))
			decoded, err := base64.StdEncoding.DecodeString(signature)
			if err != nil || !hmac.Equal(decoded, expected.Sum(nil)) {
				w.WriteHeader(http.StatusUnauthorized)
				return
			}
			next.ServeHTTP(w, r)
		})
	}
}

func WriteJSON(_ context.Context, w http.ResponseWriter, value interface{}) {
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(value)
}

func BadRequest(_ context.Context, w http.ResponseWriter, _ error) {
	w.WriteHeader(http.StatusBadRequest)
	_ = json.NewEncoder(w).Encode(ErrorEnvelope{
		Code:    "invalid_request",
		Message: "request body could not be processed",
	})
}

func ExtractBearerToken(r *http.Request) string {
	parts := strings.Fields(r.Header.Get("Authorization"))
	if len(parts) != 2 || !strings.EqualFold(parts[0], "Bearer") {
		return ""
	}
	return parts[1]
}

func WithSessionToken(ctx context.Context, token *SessionToken) context.Context {
	return context.WithValue(ctx, sessionTokenKey, token)
}

func SessionTokenFromContext(ctx context.Context) *SessionToken {
	token, _ := ctx.Value(sessionTokenKey).(*SessionToken)
	return token
}

func PopulateSessionToken(claims TokenClaims) (*SessionToken, error) {
	if claims.TenantID == "" || claims.Subject == "" {
		return nil, errors.New("required claim missing")
	}
	expiresAt, err := time.Parse(time.RFC3339, claims.ExpiresAt)
	if err != nil {
		return nil, err
	}
	return &SessionToken{
		TenantID:     claims.TenantID,
		Organization: claims.Organization,
		Region:       claims.Region,
		Subject:      claims.Subject,
		Scopes:       claims.Scopes,
		Authorities:  claims.Authorities,
		ClientID:     claims.ClientID,
		ExpiresAt:    expiresAt,
		JwtID:        claims.JwtID,
	}, nil
}

func hasClaim(token *SessionToken, requiredClaim string) bool {
	for _, scope := range token.Scopes {
		if scope == requiredClaim {
			return true
		}
	}
	for _, authority := range token.Authorities {
		if authority == requiredClaim {
			return true
		}
	}
	return false
}

func isIgnoredPath(path string, ignored []string) bool {
	for _, ignoredPath := range ignored {
		if path == ignoredPath {
			return true
		}
	}
	return false
}

func timestampFresh(raw string, maxAge time.Duration) bool {
	timestamp, err := time.Parse(time.RFC3339, raw)
	if err != nil {
		return false
	}
	return time.Since(timestamp) <= maxAge
}
