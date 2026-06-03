package main

import (
	"bytes"
	"encoding/json"
	"fmt"
	"go/ast"
	"go/constant"
	"go/format"
	"go/token"
	"go/types"
	"os"
	"path/filepath"
	"strings"

	"golang.org/x/tools/go/packages"
)

type request struct {
	Dir      string      `json:"dir"`
	GOOS     string      `json:"goos,omitempty"`
	GOARCH   string      `json:"goarch,omitempty"`
	Tags     []string    `json:"tags,omitempty"`
	Patterns []string    `json:"patterns"`
	Queries  []typeQuery `json:"queries"`
	// EmitSemantic keeps the legacy type facts stable while allowing Rust to
	// opt into the broader compiler-backed semantic contract.
	EmitSemantic bool `json:"emitSemantic,omitempty"`
}

type typeQuery struct {
	ImportPath string `json:"importPath"`
	Name       string `json:"name"`
}

type response struct {
	Facts       []typeFact       `json:"facts"`
	Diagnostics []string         `json:"diagnostics,omitempty"`
	Semantic    *semanticProgram `json:"semantic,omitempty"`
}

type typeFact struct {
	ImportPath string      `json:"importPath"`
	Name       string      `json:"name"`
	Kind       string      `json:"kind"`
	Underlying string      `json:"underlying"`
	Methods    []string    `json:"methods,omitempty"`
	Fields     []fieldFact `json:"fields,omitempty"`
}

type fieldFact struct {
	Name     string `json:"name"`
	Type     string `json:"type"`
	Tag      string `json:"tag,omitempty"`
	Embedded bool   `json:"embedded,omitempty"`
}

type semanticProgram struct {
	SchemaVersion uint16               `json:"schemaVersion"`
	Packages      []semanticPackage    `json:"packages"`
	Diagnostics   []semanticDiagnostic `json:"diagnostics,omitempty"`
}

type semanticPackage struct {
	ImportPath      string                   `json:"importPath"`
	Name            string                   `json:"name"`
	ModulePath      string                   `json:"modulePath,omitempty"`
	Files           []string                 `json:"files,omitempty"`
	Types           []semanticType           `json:"types,omitempty"`
	Symbols         []semanticSymbol         `json:"symbols,omitempty"`
	Constants       []semanticConst          `json:"constants,omitempty"`
	Calls           []semanticCall           `json:"calls,omitempty"`
	RouteCandidates []semanticRouteCandidate `json:"routeCandidates,omitempty"`
}

type semanticType struct {
	Name       string          `json:"name"`
	Kind       string          `json:"kind"`
	Underlying string          `json:"underlying"`
	Methods    []string        `json:"methods,omitempty"`
	Fields     []semanticField `json:"fields,omitempty"`
	Span       *semanticSpan   `json:"span,omitempty"`
}

type semanticField struct {
	Name     string        `json:"name"`
	Type     string        `json:"type"`
	Tag      string        `json:"tag,omitempty"`
	Embedded bool          `json:"embedded,omitempty"`
	Exported bool          `json:"exported,omitempty"`
	Span     *semanticSpan `json:"span,omitempty"`
}

type semanticSymbol struct {
	Name       string        `json:"name"`
	Kind       string        `json:"kind"`
	Receiver   string        `json:"receiver,omitempty"`
	Signature  string        `json:"signature,omitempty"`
	Parameters []string      `json:"parameters,omitempty"`
	Returns    []string      `json:"returns,omitempty"`
	Span       *semanticSpan `json:"span,omitempty"`
}

type semanticConst struct {
	Name  string        `json:"name"`
	Type  string        `json:"type"`
	Value string        `json:"value"`
	Span  *semanticSpan `json:"span,omitempty"`
}

type semanticCall struct {
	Callee       string             `json:"callee"`
	ReceiverType string             `json:"receiverType,omitempty"`
	Function     string             `json:"function,omitempty"`
	Arguments    []semanticArgument `json:"arguments,omitempty"`
	ResultType   string             `json:"resultType,omitempty"`
	Span         *semanticSpan      `json:"span,omitempty"`
}

type semanticArgument struct {
	Expression string `json:"expression"`
	Type       string `json:"type"`
	Constant   string `json:"constant,omitempty"`
}

type semanticRouteCandidate struct {
	Framework  string        `json:"framework"`
	API        string        `json:"api"`
	Path       string        `json:"path,omitempty"`
	Methods    []string      `json:"methods,omitempty"`
	Handler    string        `json:"handler,omitempty"`
	RouterType string        `json:"routerType,omitempty"`
	Span       *semanticSpan `json:"span,omitempty"`
}

type semanticDiagnostic struct {
	Message string        `json:"message"`
	Span    *semanticSpan `json:"span,omitempty"`
}

type semanticSpan struct {
	File        string `json:"file"`
	ByteStart   int    `json:"byteStart"`
	ByteEnd     int    `json:"byteEnd"`
	StartLine   int    `json:"startLine"`
	StartColumn int    `json:"startColumn"`
	EndLine     int    `json:"endLine"`
	EndColumn   int    `json:"endColumn"`
	NodeKind    string `json:"nodeKind"`
}

func main() {
	var req request
	if err := json.NewDecoder(os.Stdin).Decode(&req); err != nil {
		fail(fmt.Errorf("decode request: %w", err))
	}

	env := cleanPackageEnv(os.Environ())
	if _, err := os.Stat(filepath.Join(req.Dir, "go.work")); err == nil {
		env = append(env, "GOWORK="+filepath.Join(req.Dir, "go.work"))
	} else {
		env = append(env, "GOWORK=off")
	}
	if req.GOOS != "" {
		env = append(env, "GOOS="+req.GOOS)
	}
	if req.GOARCH != "" {
		env = append(env, "GOARCH="+req.GOARCH)
	}

	patterns := req.Patterns
	if len(patterns) == 0 {
		patterns = []string{"./..."}
	}
	if hasOnlyDefaultPattern(patterns) {
		if workspacePatterns := goWorkspacePatterns(req.Dir); len(workspacePatterns) > 0 {
			patterns = workspacePatterns
		}
	}

	fset := token.NewFileSet()
	mode := packages.NeedName | packages.NeedTypes | packages.NeedTypesInfo | packages.NeedImports
	if req.EmitSemantic {
		mode |= packages.NeedSyntax | packages.NeedFiles | packages.NeedCompiledGoFiles | packages.NeedModule
	}

	cfg := &packages.Config{
		Dir:   req.Dir,
		Env:   env,
		Fset:  fset,
		Mode:  mode,
		Tests: false,
	}
	if len(req.Tags) > 0 {
		cfg.BuildFlags = []string{"-tags=" + joinTags(req.Tags)}
	}

	pkgs, err := packages.Load(cfg, patterns...)
	if err != nil {
		fail(fmt.Errorf("load packages: %w", err))
	}

	queries := map[string]typeQuery{}
	for _, query := range req.Queries {
		queries[query.ImportPath+"."+query.Name] = query
	}

	var out response
	for _, pkg := range pkgs {
		for _, err := range pkg.Errors {
			out.Diagnostics = append(out.Diagnostics, err.Error())
		}
		if pkg.Types == nil {
			continue
		}
		scope := pkg.Types.Scope()
		for _, name := range scope.Names() {
			obj, ok := scope.Lookup(name).(*types.TypeName)
			if !ok {
				continue
			}
			if len(queries) > 0 {
				if _, ok := queries[pkg.PkgPath+"."+name]; !ok {
					continue
				}
			}
			out.Facts = append(out.Facts, factForType(pkg.PkgPath, obj))
		}
	}
	if req.EmitSemantic {
		out.Semantic = buildSemanticProgram(fset, pkgs)
	}

	if err := json.NewEncoder(os.Stdout).Encode(out); err != nil {
		fail(fmt.Errorf("encode response: %w", err))
	}
}

func factForType(importPath string, obj *types.TypeName) typeFact {
	fact := typeFact{
		ImportPath: importPath,
		Name:       obj.Name(),
		Kind:       kindOf(obj.Type().Underlying()),
		Underlying: obj.Type().Underlying().String(),
	}
	fact.Methods = methodNames(obj.Type())
	if strct, ok := obj.Type().Underlying().(*types.Struct); ok {
		for i := 0; i < strct.NumFields(); i++ {
			field := strct.Field(i)
			fact.Fields = append(fact.Fields, fieldFact{
				Name:     field.Name(),
				Type:     field.Type().String(),
				Tag:      strct.Tag(i),
				Embedded: field.Embedded(),
			})
		}
	}
	return fact
}

func buildSemanticProgram(fset *token.FileSet, pkgs []*packages.Package) *semanticProgram {
	program := &semanticProgram{SchemaVersion: 1}
	for _, pkg := range pkgs {
		for _, err := range pkg.Errors {
			program.Diagnostics = append(program.Diagnostics, semanticDiagnostic{Message: err.Error()})
		}
		if pkg.Types == nil {
			continue
		}
		semanticPkg := semanticPackage{
			ImportPath: pkg.PkgPath,
			Name:       pkg.Name,
			Files:      pkg.CompiledGoFiles,
		}
		if pkg.Module != nil {
			semanticPkg.ModulePath = pkg.Module.Path
		}
		scope := pkg.Types.Scope()
		for _, name := range scope.Names() {
			switch obj := scope.Lookup(name).(type) {
			case *types.TypeName:
				semanticPkg.Types = append(semanticPkg.Types, semanticTypeForObject(fset, obj))
			case *types.Const:
				semanticPkg.Constants = append(semanticPkg.Constants, semanticConst{
					Name:  obj.Name(),
					Type:  obj.Type().String(),
					Value: constantValue(obj.Val()),
					Span:  spanForRange(fset, obj.Pos(), obj.Pos(), "const"),
				})
			}
		}
		for _, file := range pkg.Syntax {
			collectSemanticFileFacts(fset, pkg, file, &semanticPkg)
		}
		program.Packages = append(program.Packages, semanticPkg)
	}
	return program
}

func semanticTypeForObject(fset *token.FileSet, obj *types.TypeName) semanticType {
	typ := obj.Type()
	underlying := typ.Underlying()
	out := semanticType{
		Name:       obj.Name(),
		Kind:       kindOf(underlying),
		Underlying: underlying.String(),
		Methods:    methodNames(typ),
		Span:       spanForRange(fset, obj.Pos(), obj.Pos(), "type"),
	}
	if strct, ok := underlying.(*types.Struct); ok {
		for i := 0; i < strct.NumFields(); i++ {
			field := strct.Field(i)
			out.Fields = append(out.Fields, semanticField{
				Name:     field.Name(),
				Type:     field.Type().String(),
				Tag:      strct.Tag(i),
				Embedded: field.Embedded(),
				Exported: field.Exported(),
				Span:     spanForRange(fset, field.Pos(), field.Pos(), "field"),
			})
		}
	}
	return out
}

func collectSemanticFileFacts(fset *token.FileSet, pkg *packages.Package, file *ast.File, out *semanticPackage) {
	for _, decl := range file.Decls {
		fn, ok := decl.(*ast.FuncDecl)
		if !ok {
			continue
		}
		symbol := semanticSymbol{
			Name: fn.Name.Name,
			Kind: "function",
			Span: spanForRange(fset, fn.Pos(), fn.End(), "function_declaration"),
		}
		if fn.Recv != nil && len(fn.Recv.List) > 0 {
			symbol.Kind = "method"
			symbol.Receiver = typeString(pkg.TypesInfo.TypeOf(fn.Recv.List[0].Type))
		}
		if obj, ok := pkg.TypesInfo.Defs[fn.Name].(*types.Func); ok {
			if sig, ok := obj.Type().(*types.Signature); ok {
				symbol.Signature = sig.String()
				symbol.Parameters = tupleTypes(sig.Params())
				symbol.Returns = tupleTypes(sig.Results())
			}
		}
		out.Symbols = append(out.Symbols, symbol)
	}

	ast.Inspect(file, func(node ast.Node) bool {
		call, ok := node.(*ast.CallExpr)
		if !ok {
			return true
		}
		semanticCall := semanticCallForExpr(fset, pkg, call)
		out.Calls = append(out.Calls, semanticCall)
		if routeCandidate, ok := routeCandidateForCall(semanticCall); ok {
			out.RouteCandidates = append(out.RouteCandidates, routeCandidate)
		}
		return true
	})
}

func semanticCallForExpr(fset *token.FileSet, pkg *packages.Package, call *ast.CallExpr) semanticCall {
	callee, receiverType, function := resolvedCallee(pkg, call.Fun)
	out := semanticCall{
		Callee:       callee,
		ReceiverType: receiverType,
		Function:     function,
		ResultType:   typeString(pkg.TypesInfo.TypeOf(call)),
		Span:         spanForRange(fset, call.Pos(), call.End(), "call_expression"),
	}
	for _, arg := range call.Args {
		out.Arguments = append(out.Arguments, semanticArgument{
			Expression: nodeString(fset, arg),
			Type:       typeString(pkg.TypesInfo.TypeOf(arg)),
			Constant:   constantValue(pkg.TypesInfo.Types[arg].Value),
		})
	}
	return out
}

func resolvedCallee(pkg *packages.Package, expr ast.Expr) (string, string, string) {
	switch fun := expr.(type) {
	case *ast.SelectorExpr:
		if selection := pkg.TypesInfo.Selections[fun]; selection != nil {
			receiver := typeString(selection.Recv())
			function := selection.Obj().Name()
			return receiver + "." + function, receiver, function
		}
		if obj, ok := pkg.TypesInfo.Uses[fun.Sel].(*types.Func); ok {
			fullName := obj.FullName()
			return fullName, "", obj.Name()
		}
		return nodeString(pkg.Fset, fun), "", fun.Sel.Name
	case *ast.Ident:
		if obj, ok := pkg.TypesInfo.Uses[fun].(*types.Func); ok {
			return obj.FullName(), "", obj.Name()
		}
		return fun.Name, "", fun.Name
	default:
		return nodeString(pkg.Fset, expr), "", ""
	}
}

func routeCandidateForCall(call semanticCall) (semanticRouteCandidate, bool) {
	if !isMuxCall(call) {
		return semanticRouteCandidate{}, false
	}
	candidate := semanticRouteCandidate{
		Framework:  "go/mux",
		API:        call.Function,
		RouterType: call.ReceiverType,
		Span:       call.Span,
	}
	switch call.Function {
	case "Handle", "HandleFunc", "Path", "PathPrefix", "Host":
		candidate.Path = firstConstantString(call.Arguments)
	case "Methods", "Schemes":
		candidate.Methods = constantStrings(call.Arguments)
	case "Headers", "Queries":
		candidate.Path = firstConstantString(call.Arguments)
	}
	if call.Function == "Handle" || call.Function == "HandleFunc" {
		if len(call.Arguments) > 1 {
			candidate.Handler = call.Arguments[len(call.Arguments)-1].Expression
		}
	}
	return candidate, true
}

func isMuxCall(call semanticCall) bool {
	return contains(call.Callee, "github.com/gorilla/mux.") ||
		contains(call.ReceiverType, "github.com/gorilla/mux.") ||
		contains(call.ReceiverType, "*mux.Router") ||
		contains(call.ReceiverType, "*mux.Route")
}

func firstConstantString(args []semanticArgument) string {
	for _, arg := range args {
		if arg.Constant != "" {
			return arg.Constant
		}
	}
	return ""
}

func constantStrings(args []semanticArgument) []string {
	var values []string
	for _, arg := range args {
		if arg.Constant != "" {
			values = append(values, arg.Constant)
		}
	}
	return values
}

func methodNames(typ types.Type) []string {
	var methods []string
	if named, ok := typ.(*types.Named); ok {
		for i := 0; i < named.NumMethods(); i++ {
			methods = append(methods, named.Method(i).Name())
		}
	}
	if iface, ok := typ.Underlying().(*types.Interface); ok {
		iface = iface.Complete()
		for i := 0; i < iface.NumExplicitMethods(); i++ {
			methods = append(methods, iface.ExplicitMethod(i).Name())
		}
	}
	return methods
}

func tupleTypes(tuple *types.Tuple) []string {
	if tuple == nil {
		return nil
	}
	var values []string
	for i := 0; i < tuple.Len(); i++ {
		values = append(values, tuple.At(i).Type().String())
	}
	return values
}

func typeString(typ types.Type) string {
	if typ == nil {
		return ""
	}
	return typ.String()
}

func constantValue(value constant.Value) string {
	if value == nil {
		return ""
	}
	if value.Kind() == constant.String {
		return constant.StringVal(value)
	}
	return value.ExactString()
}

func spanForRange(fset *token.FileSet, start token.Pos, end token.Pos, kind string) *semanticSpan {
	if !start.IsValid() {
		return nil
	}
	startPos := fset.PositionFor(start, false)
	endPos := fset.PositionFor(end, false)
	return &semanticSpan{
		File:        startPos.Filename,
		ByteStart:   startPos.Offset,
		ByteEnd:     endPos.Offset,
		StartLine:   startPos.Line,
		StartColumn: startPos.Column,
		EndLine:     endPos.Line,
		EndColumn:   endPos.Column,
		NodeKind:    kind,
	}
}

func nodeString(fset *token.FileSet, node any) string {
	var buf bytes.Buffer
	if err := format.Node(&buf, fset, node); err != nil {
		return ""
	}
	return buf.String()
}

func contains(value string, needle string) bool {
	return len(value) >= len(needle) && bytes.Contains([]byte(value), []byte(needle))
}

func kindOf(typ types.Type) string {
	switch typ.(type) {
	case *types.Struct:
		return "struct"
	case *types.Interface:
		return "interface"
	case *types.Map:
		return "map"
	case *types.Slice, *types.Array:
		return "array"
	case *types.Basic:
		return "basic"
	default:
		return "other"
	}
}

func joinTags(tags []string) string {
	out := ""
	for i, tag := range tags {
		if i > 0 {
			out += ","
		}
		out += tag
	}
	return out
}

func cleanPackageEnv(env []string) []string {
	out := env[:0]
	for _, value := range env {
		if len(value) >= len("GOWORK=") && value[:len("GOWORK=")] == "GOWORK=" {
			continue
		}
		out = append(out, value)
	}
	return out
}

func hasOnlyDefaultPattern(patterns []string) bool {
	return len(patterns) == 1 && patterns[0] == "./..."
}

func goWorkspacePatterns(dir string) []string {
	raw, err := os.ReadFile(filepath.Join(dir, "go.work"))
	if err != nil {
		return nil
	}
	var patterns []string
	for _, line := range strings.Split(string(raw), "\n") {
		line = strings.TrimSpace(line)
		line = strings.Trim(line, `"`)
		if !strings.HasPrefix(line, "./") {
			continue
		}
		line = strings.TrimRight(line, ")")
		line = strings.TrimSpace(line)
		if line == "" {
			continue
		}
		patterns = append(patterns, filepath.ToSlash(strings.TrimRight(line, "/")+"/..."))
	}
	return patterns
}

func fail(err error) {
	_ = json.NewEncoder(os.Stdout).Encode(response{Diagnostics: []string{err.Error()}})
	os.Exit(1)
}
