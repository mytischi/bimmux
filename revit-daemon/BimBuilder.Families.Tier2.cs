using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed formula AST, evaluator, dimensional unit annotator, and Revit formula transpiler
    /// for BIMCraft -> Revit Tier-2 parametric family compilation (ARC-67).
    /// Zero RevitAPI references so all methods execute directly in headless xUnit tests.
    /// </summary>
    internal static class ParametricFormulaEngine
    {
        internal enum CanonicalDatum
        {
            None,
            Zero,
            NegHalfWidth,
            PosHalfWidth,
            NegHalfWallThickness,
            PosHalfWallThickness
        }

        internal abstract class ExprNode
        {
        }

        internal sealed class NumNode : ExprNode
        {
            public double Value { get; }
            public NumNode(double value) { Value = value; }
        }

        internal sealed class ParamNode : ExprNode
        {
            public string Name { get; }
            public ParamNode(string name) { Name = name; }
        }

        internal sealed class UnaryNode : ExprNode
        {
            public string Op { get; }
            public ExprNode Operand { get; }
            public UnaryNode(string op, ExprNode operand) { Op = op; Operand = operand; }
        }

        internal sealed class BinaryNode : ExprNode
        {
            public string Op { get; }
            public ExprNode Left { get; }
            public ExprNode Right { get; }
            public BinaryNode(string op, ExprNode left, ExprNode right) { Op = op; Left = left; Right = right; }
        }

        internal sealed class FuncNode : ExprNode
        {
            public string Name { get; }
            public List<ExprNode> Args { get; }
            public FuncNode(string name, List<ExprNode> args) { Name = name; Args = args; }
        }

        private enum TokKind
        {
            Number,
            Param,
            Func,
            Plus,
            Minus,
            Star,
            Slash,
            LParen,
            RParen,
            Comma,
            Lt,
            Le,
            Gt,
            Ge,
            Eq,
            Ne,
            Not,
            Eof
        }

        private readonly struct Token
        {
            public TokKind Kind { get; }
            public string Text { get; }
            public double Num { get; }
            public Token(TokKind kind, string text, double num = 0.0) { Kind = kind; Text = text; Num = num; }
        }

        private static readonly HashSet<string> KnownFunctions = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "min", "max", "abs", "sqrt", "not"
        };

        internal static string NormalizeExprKey(string expr)
        {
            if (string.IsNullOrWhiteSpace(expr))
                return "0";
            var sb = new StringBuilder(expr.Length);
            bool prevSpace = false;
            foreach (char c in expr.Trim())
            {
                if (char.IsWhiteSpace(c))
                {
                    if (!prevSpace)
                    {
                        sb.Append(' ');
                        prevSpace = true;
                    }
                }
                else
                {
                    sb.Append(c);
                    prevSpace = false;
                }
            }
            return sb.ToString();
        }

        internal static CanonicalDatum DetectCanonicalDatum(string expr)
        {
            if (string.IsNullOrWhiteSpace(expr))
                return CanonicalDatum.Zero;

            string compact = StripOuterParens(expr.Trim()).Replace(" ", string.Empty).ToLowerInvariant();
            if (compact == "0" || compact == "0.0" || compact == "-0" || compact == "-0.0")
                return CanonicalDatum.Zero;
            if (compact == "-width/2" || compact == "-(width)/2" || compact == "-(width/2)")
                return CanonicalDatum.NegHalfWidth;
            if (compact == "width/2" || compact == "(width)/2")
                return CanonicalDatum.PosHalfWidth;
            if (compact == "-wallthickness/2" || compact == "-(wallthickness)/2" || compact == "-(wallthickness/2)")
                return CanonicalDatum.NegHalfWallThickness;
            if (compact == "wallthickness/2" || compact == "(wallthickness)/2")
                return CanonicalDatum.PosHalfWallThickness;
            return CanonicalDatum.None;
        }

        private static string StripOuterParens(string s)
        {
            while (s.Length >= 2 && s[0] == '(' && s[s.Length - 1] == ')')
            {
                int depth = 0;
                bool wrapsWhole = true;
                for (int i = 0; i < s.Length; i++)
                {
                    if (s[i] == '(') depth++;
                    else if (s[i] == ')') depth--;
                    if (depth == 0 && i < s.Length - 1)
                    {
                        wrapsWhole = false;
                        break;
                    }
                }
                if (!wrapsWhole) break;
                s = s.Substring(1, s.Length - 2).Trim();
            }
            return s;
        }

        internal static ExprNode Parse(string expr, IEnumerable<string> knownParamNames = null)
        {
            if (string.IsNullOrWhiteSpace(expr))
                return new NumNode(0.0);

            var sortedParams = new List<string>();
            if (knownParamNames != null)
            {
                foreach (var p in knownParamNames)
                {
                    if (!string.IsNullOrWhiteSpace(p))
                        sortedParams.Add(p.Trim());
                }
            }
            if (!sortedParams.Any(p => p.Equals("Wall Thickness", StringComparison.OrdinalIgnoreCase)))
                sortedParams.Add("Wall Thickness");
            sortedParams = sortedParams
                .Distinct(StringComparer.OrdinalIgnoreCase)
                .OrderByDescending(p => p.Length)
                .ToList();

            var tokens = Tokenize(expr, sortedParams);
            int pos = 0;
            var node = ParseNot(tokens, ref pos);
            if (pos >= tokens.Count || tokens[pos].Kind != TokKind.Eof)
                throw new FormatException($"Unexpected token '{(pos < tokens.Count ? tokens[pos].Text : "")}' in expression '{expr}'.");
            return node;
        }

        private static List<Token> Tokenize(string s, List<string> sortedParams)
        {
            var tokens = new List<Token>();
            int i = 0;
            int n = s.Length;

            while (i < n)
            {
                char c = s[i];
                if (char.IsWhiteSpace(c)) { i++; continue; }

                // Two-character comparison operators
                if (i + 1 < n)
                {
                    string two = s.Substring(i, 2);
                    if (two == "<=") { tokens.Add(new Token(TokKind.Le, two)); i += 2; continue; }
                    if (two == ">=") { tokens.Add(new Token(TokKind.Ge, two)); i += 2; continue; }
                    if (two == "==") { tokens.Add(new Token(TokKind.Eq, two)); i += 2; continue; }
                    if (two == "!=") { tokens.Add(new Token(TokKind.Ne, two)); i += 2; continue; }
                }

                // Single-character operators
                switch (c)
                {
                    case '+': tokens.Add(new Token(TokKind.Plus, "+")); i++; continue;
                    case '-': tokens.Add(new Token(TokKind.Minus, "-")); i++; continue;
                    case '*': tokens.Add(new Token(TokKind.Star, "*")); i++; continue;
                    case '/': tokens.Add(new Token(TokKind.Slash, "/")); i++; continue;
                    case '(': tokens.Add(new Token(TokKind.LParen, "(")); i++; continue;
                    case ')': tokens.Add(new Token(TokKind.RParen, ")")); i++; continue;
                    case ',': tokens.Add(new Token(TokKind.Comma, ",")); i++; continue;
                    case '<': tokens.Add(new Token(TokKind.Lt, "<")); i++; continue;
                    case '>': tokens.Add(new Token(TokKind.Gt, ">")); i++; continue;
                    case '=': tokens.Add(new Token(TokKind.Eq, "=")); i++; continue;
                    case '!': tokens.Add(new Token(TokKind.Not, "!")); i++; continue;
                }

                // Number literal
                if (char.IsDigit(c) || (c == '.' && i + 1 < n && char.IsDigit(s[i + 1])))
                {
                    int start = i;
                    while (i < n && (char.IsDigit(s[i]) || s[i] == '.')) i++;
                    string numStr = s.Substring(start, i - start);
                    if (!double.TryParse(numStr, NumberStyles.Float, CultureInfo.InvariantCulture, out double val))
                        throw new FormatException($"Invalid number '{numStr}' in expression '{s}'.");
                    tokens.Add(new Token(TokKind.Number, numStr, val));
                    continue;
                }

                // Longest-match known parameter name (handles multi-word names like "Frame Width", "Wall Thickness")
                string matchedParam = null;
                foreach (var p in sortedParams)
                {
                    if (i + p.Length <= n && string.Compare(s, i, p, 0, p.Length, StringComparison.OrdinalIgnoreCase) == 0)
                    {
                        bool boundaryOk = (i + p.Length == n) || !IsIdentChar(s[i + p.Length]);
                        if (boundaryOk)
                        {
                            matchedParam = p;
                            break;
                        }
                    }
                }
                if (matchedParam != null)
                {
                    tokens.Add(new Token(TokKind.Param, matchedParam));
                    i += matchedParam.Length;
                    continue;
                }

                // Function keyword or uncatalogued identifier
                if (char.IsLetter(c) || c == '_')
                {
                    int start = i;
                    while (i < n && IsIdentChar(s[i])) i++;
                    string word = s.Substring(start, i - start);
                    int look = i;
                    while (look < n && char.IsWhiteSpace(s[look])) look++;
                    if (look < n && s[look] == '(' && KnownFunctions.Contains(word))
                    {
                        tokens.Add(new Token(TokKind.Func, word.ToLowerInvariant()));
                    }
                    else
                    {
                        tokens.Add(new Token(TokKind.Param, word));
                    }
                    continue;
                }

                throw new FormatException($"Unexpected character '{c}' at index {i} in expression '{s}'.");
            }

            tokens.Add(new Token(TokKind.Eof, string.Empty));
            return tokens;
        }

        private static bool IsIdentChar(char c) => char.IsLetterOrDigit(c) || c == '_';

        private static ExprNode ParseNot(List<Token> toks, ref int pos)
        {
            if (pos < toks.Count && toks[pos].Kind == TokKind.Not)
            {
                pos++;
                return new UnaryNode("!", ParseNot(toks, ref pos));
            }
            return ParseComparison(toks, ref pos);
        }

        private static ExprNode ParseComparison(List<Token> toks, ref int pos)
        {
            var left = ParseAddSub(toks, ref pos);
            if (pos < toks.Count)
            {
                var k = toks[pos].Kind;
                if (k == TokKind.Lt || k == TokKind.Le || k == TokKind.Gt || k == TokKind.Ge || k == TokKind.Eq || k == TokKind.Ne)
                {
                    string op = toks[pos].Text;
                    pos++;
                    var right = ParseAddSub(toks, ref pos);
                    return new BinaryNode(op, left, right);
                }
            }
            return left;
        }

        private static ExprNode ParseAddSub(List<Token> toks, ref int pos)
        {
            var lhs = ParseMulDiv(toks, ref pos);
            while (pos < toks.Count && (toks[pos].Kind == TokKind.Plus || toks[pos].Kind == TokKind.Minus))
            {
                string op = toks[pos].Text;
                pos++;
                var rhs = ParseMulDiv(toks, ref pos);
                lhs = new BinaryNode(op, lhs, rhs);
            }
            return lhs;
        }

        private static ExprNode ParseMulDiv(List<Token> toks, ref int pos)
        {
            var lhs = ParseUnary(toks, ref pos);
            while (pos < toks.Count && (toks[pos].Kind == TokKind.Star || toks[pos].Kind == TokKind.Slash))
            {
                string op = toks[pos].Text;
                pos++;
                var rhs = ParseUnary(toks, ref pos);
                lhs = new BinaryNode(op, lhs, rhs);
            }
            return lhs;
        }

        private static ExprNode ParseUnary(List<Token> toks, ref int pos)
        {
            if (pos >= toks.Count)
                throw new FormatException("Unexpected end of expression.");

            var t = toks[pos];
            if (t.Kind == TokKind.Plus)
            {
                pos++;
                return ParseUnary(toks, ref pos);
            }
            if (t.Kind == TokKind.Minus)
            {
                pos++;
                return new UnaryNode("-", ParseUnary(toks, ref pos));
            }
            if (t.Kind == TokKind.Not)
            {
                pos++;
                return new UnaryNode("!", ParseUnary(toks, ref pos));
            }
            if (t.Kind == TokKind.Number)
            {
                pos++;
                return new NumNode(t.Num);
            }
            if (t.Kind == TokKind.Param)
            {
                pos++;
                return new ParamNode(t.Text);
            }
            if (t.Kind == TokKind.Func)
            {
                string fn = t.Text;
                pos++;
                if (pos >= toks.Count || toks[pos].Kind != TokKind.LParen)
                    throw new FormatException($"Expected '(' after function '{fn}'.");
                pos++;
                var args = new List<ExprNode>();
                if (pos < toks.Count && toks[pos].Kind != TokKind.RParen)
                {
                    args.Add(ParseNot(toks, ref pos));
                    while (pos < toks.Count && toks[pos].Kind == TokKind.Comma)
                    {
                        pos++;
                        args.Add(ParseNot(toks, ref pos));
                    }
                }
                if (pos >= toks.Count || toks[pos].Kind != TokKind.RParen)
                    throw new FormatException($"Expected ')' closing function '{fn}'.");
                pos++;
                return new FuncNode(fn, args);
            }
            if (t.Kind == TokKind.LParen)
            {
                pos++;
                var inner = ParseNot(toks, ref pos);
                if (pos >= toks.Count || toks[pos].Kind != TokKind.RParen)
                    throw new FormatException("Unclosed '(' in expression.");
                pos++;
                return inner;
            }

            throw new FormatException($"Unexpected token '{t.Text}' in expression.");
        }

        internal static bool IsConstant(ExprNode node, out double value)
        {
            if (node is NumNode nn) { value = nn.Value; return true; }
            if (node is UnaryNode un && un.Op == "-" && IsConstant(un.Operand, out double iv)) { value = -iv; return true; }
            if (node is BinaryNode bn && IsConstant(bn.Left, out double l) && IsConstant(bn.Right, out double r))
            {
                switch (bn.Op)
                {
                    case "+": value = l + r; return true;
                    case "-": value = l - r; return true;
                    case "*": value = l * r; return true;
                    case "/" when Math.Abs(r) > 1e-12: value = l / r; return true;
                }
            }
            value = 0.0;
            return false;
        }

        internal static string TryGetSingleParamName(ExprNode node)
        {
            return node is ParamNode pn ? pn.Name : null;
        }

        internal static bool ReferencesAnyParameter(ExprNode node, ISet<string> paramNames)
        {
            if (node == null || paramNames == null || paramNames.Count == 0)
                return false;
            if (node is ParamNode pn)
                return paramNames.Contains(pn.Name);
            if (node is UnaryNode un)
                return ReferencesAnyParameter(un.Operand, paramNames);
            if (node is BinaryNode bn)
                return ReferencesAnyParameter(bn.Left, paramNames) || ReferencesAnyParameter(bn.Right, paramNames);
            if (node is FuncNode fn && fn.Args != null)
            {
                foreach (var arg in fn.Args)
                {
                    if (ReferencesAnyParameter(arg, paramNames))
                        return true;
                }
            }
            return false;
        }

        internal static double Evaluate(ExprNode node, IReadOnlyDictionary<string, double> vars)
        {
            if (node is NumNode nn) return nn.Value;
            if (node is ParamNode pn)
            {
                if (vars != null && vars.TryGetValue(pn.Name, out double v))
                    return v;
                if (vars != null)
                {
                    foreach (var kv in vars)
                    {
                        if (string.Equals(kv.Key, pn.Name, StringComparison.OrdinalIgnoreCase))
                            return kv.Value;
                    }
                }
                throw new KeyNotFoundException($"Undefined parameter '{pn.Name}' during expression evaluation.");
            }
            if (node is UnaryNode un)
            {
                double val = Evaluate(un.Operand, vars);
                if (un.Op == "!") return Math.Abs(val) <= 1e-9 ? 1.0 : 0.0;
                return un.Op == "-" ? -val : val;
            }
            if (node is BinaryNode bn)
            {
                double l = Evaluate(bn.Left, vars);
                double r = Evaluate(bn.Right, vars);
                switch (bn.Op)
                {
                    case "+": return l + r;
                    case "-": return l - r;
                    case "*": return l * r;
                    case "/":
                        if (Math.Abs(r) < 1e-12) throw new DivideByZeroException("Division by zero in family expression.");
                        return l / r;
                    case "<": return l < r ? 1.0 : 0.0;
                    case "<=": return l <= r ? 1.0 : 0.0;
                    case ">": return l > r ? 1.0 : 0.0;
                    case ">=": return l >= r ? 1.0 : 0.0;
                    case "==":
                    case "=": return Math.Abs(l - r) < 1e-6 ? 1.0 : 0.0;
                    case "!=": return Math.Abs(l - r) >= 1e-6 ? 1.0 : 0.0;
                }
            }
            if (node is FuncNode fn)
            {
                switch (fn.Name)
                {
                    case "abs": return Math.Abs(Evaluate(fn.Args[0], vars));
                    case "sqrt": return Math.Sqrt(Math.Max(0.0, Evaluate(fn.Args[0], vars)));
                    case "min": return Math.Min(Evaluate(fn.Args[0], vars), Evaluate(fn.Args[1], vars));
                    case "max": return Math.Max(Evaluate(fn.Args[0], vars), Evaluate(fn.Args[1], vars));
                    case "not": return Math.Abs(Evaluate(fn.Args[0], vars)) <= 1e-9 ? 1.0 : 0.0;
                }
            }
            throw new InvalidOperationException("Unsupported AST node.");
        }

        internal static bool EvaluateBool(ExprNode node, IReadOnlyDictionary<string, double> vars)
        {
            return Math.Abs(Evaluate(node, vars)) > 1e-9;
        }

        internal static string FormatMmLiteral(double mm)
        {
            // Bare numeric length literals are interpreted by Revit FamilyManager.SetFormula
            // in the family document's display length unit (enforced to UnitTypeId.Millimeters),
            // making formulas 100% locale-independent across EN ("mm"), RU ("мм"), DE, ZH, JP, etc.
            return FormatScalarLiteral(mm);
        }

        internal static string FormatScalarLiteral(double val)
        {
            if (Math.Abs(val - Math.Round(val)) < 1e-6)
                return ((long)Math.Round(val)).ToString(CultureInfo.InvariantCulture);
            return val.ToString("0.######", CultureInfo.InvariantCulture);
        }

        /// <summary>
        /// Transpiles a parsed BIMCraft expression into valid Autodesk Revit Family Formula syntax:
        /// - Substitutes localized built-in Revit parameter names (e.g. Width -> Ширина, Wall Thickness -> _bm_wt).
        /// - Annotates bare length literals with ` mm` while keeping dimensionless factors/divisors unitless.
        /// - Rewrites `min(a,b)` / `max(a,b)` into Revit `if(...)` expressions.
        /// - Rewrites `<=`, `>=`, `==`, `!=` into Revit-legal `not(a > b)`, `not(a < b)`, `a = b`, `not(a = b)`.
        /// </summary>
        internal static string TranspileToRevitFormula(
            ExprNode node,
            IReadOnlyDictionary<string, string> paramNameMap,
            IReadOnlyDictionary<string, bool> paramIsLength,
            bool expectLength,
            out bool usesWallThickness)
        {
            usesWallThickness = false;
            return EmitNode(node, paramNameMap, paramIsLength, expectLength, ref usesWallThickness);
        }

        private static bool InferIsLength(ExprNode node, IReadOnlyDictionary<string, bool> paramIsLength)
        {
            if (node is NumNode) return false;
            if (node is ParamNode pn)
            {
                if (pn.Name.Equals("Wall Thickness", StringComparison.OrdinalIgnoreCase))
                    return true;
                if (paramIsLength != null)
                {
                    if (paramIsLength.TryGetValue(pn.Name, out bool isLen))
                        return isLen;
                    foreach (var kv in paramIsLength)
                    {
                        if (string.Equals(kv.Key, pn.Name, StringComparison.OrdinalIgnoreCase))
                            return kv.Value;
                    }
                }
                return true; // Default BIMCraft parameter spec is Length
            }
            if (node is UnaryNode un) return un.Op == "!" ? false : InferIsLength(un.Operand, paramIsLength);
            if (node is FuncNode fn)
            {
                if (fn.Name == "min" || fn.Name == "max" || fn.Name == "abs")
                    return fn.Args.Any(a => InferIsLength(a, paramIsLength));
                return false;
            }
            if (node is BinaryNode bn)
            {
                bool l = InferIsLength(bn.Left, paramIsLength);
                bool r = InferIsLength(bn.Right, paramIsLength);
                if (bn.Op == "+" || bn.Op == "-") return l || r;
                if (bn.Op == "*") return l ^ r;
                if (bn.Op == "/") return l && !r;
                return false;
            }
            return false;
        }

        private static string EmitNode(
            ExprNode node,
            IReadOnlyDictionary<string, string> paramNameMap,
            IReadOnlyDictionary<string, bool> paramIsLength,
            bool expectLength,
            ref bool usesWallThickness)
        {
            if (node is NumNode nn)
                return expectLength ? FormatMmLiteral(nn.Value) : FormatScalarLiteral(nn.Value);

            if (node is ParamNode pn)
            {
                if (pn.Name.Equals("Wall Thickness", StringComparison.OrdinalIgnoreCase))
                    usesWallThickness = true;
                if (paramNameMap != null)
                {
                    if (paramNameMap.TryGetValue(pn.Name, out string mapped))
                        return mapped;
                    foreach (var kv in paramNameMap)
                    {
                        if (string.Equals(kv.Key, pn.Name, StringComparison.OrdinalIgnoreCase))
                            return kv.Value;
                    }
                }
                return pn.Name;
            }

            if (node is UnaryNode un)
            {
                if (un.Op == "!")
                {
                    string negInner = EmitNode(un.Operand, paramNameMap, paramIsLength, expectLength: false, ref usesWallThickness);
                    return $"not({negInner})";
                }
                string inner = EmitNode(un.Operand, paramNameMap, paramIsLength, expectLength, ref usesWallThickness);
                if (un.Operand is BinaryNode)
                    return $"{un.Op}({inner})";
                return $"{un.Op}{inner}";
            }

            if (node is FuncNode fn)
            {
                if (fn.Name == "min" && fn.Args.Count == 2)
                {
                    bool argLen = expectLength || InferIsLength(fn.Args[0], paramIsLength) || InferIsLength(fn.Args[1], paramIsLength);
                    string a = EmitNode(fn.Args[0], paramNameMap, paramIsLength, argLen, ref usesWallThickness);
                    string b = EmitNode(fn.Args[1], paramNameMap, paramIsLength, argLen, ref usesWallThickness);
                    return $"if(({a}) < ({b}), {a}, {b})";
                }
                if (fn.Name == "max" && fn.Args.Count == 2)
                {
                    bool argLen = expectLength || InferIsLength(fn.Args[0], paramIsLength) || InferIsLength(fn.Args[1], paramIsLength);
                    string a = EmitNode(fn.Args[0], paramNameMap, paramIsLength, argLen, ref usesWallThickness);
                    string b = EmitNode(fn.Args[1], paramNameMap, paramIsLength, argLen, ref usesWallThickness);
                    return $"if(({a}) > ({b}), {a}, {b})";
                }
                if ((fn.Name == "abs" || fn.Name == "sqrt") && fn.Args.Count == 1)
                {
                    bool argLen = fn.Name == "abs" && (expectLength || InferIsLength(fn.Args[0], paramIsLength));
                    string a = EmitNode(fn.Args[0], paramNameMap, paramIsLength, argLen, ref usesWallThickness);
                    return $"{fn.Name}({a})";
                }
                if (fn.Name == "not" && fn.Args.Count == 1)
                {
                    string a = EmitNode(fn.Args[0], paramNameMap, paramIsLength, expectLength: false, ref usesWallThickness);
                    return $"not({a})";
                }
                throw new NotSupportedException($"Unsupported Revit formula function '{fn.Name}'.");
            }

            if (node is BinaryNode bn)
            {
                if (bn.Op == "<" || bn.Op == "<=" || bn.Op == ">" || bn.Op == ">=" || bn.Op == "==" || bn.Op == "=" || bn.Op == "!=")
                {
                    bool cmpLen = InferIsLength(bn.Left, paramIsLength) || InferIsLength(bn.Right, paramIsLength);
                    string l = EmitNode(bn.Left, paramNameMap, paramIsLength, cmpLen, ref usesWallThickness);
                    string r = EmitNode(bn.Right, paramNameMap, paramIsLength, cmpLen, ref usesWallThickness);
                    switch (bn.Op)
                    {
                        case "<": return $"({l}) < ({r})";
                        case ">": return $"({l}) > ({r})";
                        case "<=": return $"not(({l}) > ({r}))";
                        case ">=": return $"not(({l}) < ({r}))";
                        case "==":
                        case "=": return $"({l}) = ({r})";
                        case "!=": return $"not(({l}) = ({r}))";
                    }
                }

                if (bn.Op == "+" || bn.Op == "-")
                {
                    bool sideLen = expectLength || InferIsLength(bn.Left, paramIsLength) || InferIsLength(bn.Right, paramIsLength);
                    string l = EmitNode(bn.Left, paramNameMap, paramIsLength, sideLen, ref usesWallThickness);
                    string r = EmitNode(bn.Right, paramNameMap, paramIsLength, sideLen, ref usesWallThickness);
                    if (bn.Op == "-" && bn.Right is BinaryNode rbn && (rbn.Op == "+" || rbn.Op == "-"))
                        return $"({l}) - ({r})";
                    return $"({l} {bn.Op} {r})";
                }

                if (bn.Op == "*")
                {
                    bool lLen = InferIsLength(bn.Left, paramIsLength);
                    bool rLen = InferIsLength(bn.Right, paramIsLength);
                    bool emitLeftLen = lLen || (expectLength && !rLen && !(bn.Left is NumNode));
                    bool emitRightLen = rLen || (expectLength && !emitLeftLen);
                    string l = EmitNode(bn.Left, paramNameMap, paramIsLength, emitLeftLen, ref usesWallThickness);
                    string r = EmitNode(bn.Right, paramNameMap, paramIsLength, emitRightLen, ref usesWallThickness);
                    return $"({l} * {r})";
                }

                if (bn.Op == "/")
                {
                    bool lLen = InferIsLength(bn.Left, paramIsLength);
                    bool rLen = InferIsLength(bn.Right, paramIsLength);
                    bool emitLeftLen = lLen || expectLength;
                    bool emitRightLen = rLen && !expectLength;
                    string l = EmitNode(bn.Left, paramNameMap, paramIsLength, emitLeftLen, ref usesWallThickness);
                    string r = EmitNode(bn.Right, paramNameMap, paramIsLength, emitRightLen, ref usesWallThickness);
                    return $"({l} / {r})";
                }
            }

            throw new InvalidOperationException("Unsupported AST node during Revit formula emission.");
        }

        internal sealed class EvaluatedPolygonExtrusion
        {
            public string Plane { get; set; } = "xy";
            public List<List<(double U, double V)>> LoopsMm { get; set; } = new List<List<(double U, double V)>>();
            /// <summary>
            /// Optional exact 2D curve loops (outer loop at index 0, inner void/hole loops at indices 1..N)
            /// preserving true circular arcs (with full circles pre-split into two 180-deg arcs) for native
            /// Revit <c>Arc.Create(start, end, mid)</c> extrusion sketches.
            /// </summary>
            public List<List<EvaluatedSketchCurve2D>> CurveLoops { get; set; }
            public bool HasExactCurves => CurveLoops != null && CurveLoops.Count > 0;
            public double FromMm { get; set; }
            public double ToMm { get; set; }
            public double MinXMm { get; set; }
            public double MaxXMm { get; set; }
            public double MinYMm { get; set; }
            public double MaxYMm { get; set; }
            public double MinZMm { get; set; }
            public double MaxZMm { get; set; }
        }

        internal static (double X, double Y, double Z) MapPlaneUvw(string plane, double u, double v, double w)
        {
            switch ((plane ?? "xy").Trim().ToLowerInvariant())
            {
                case "xz":
                    return (u, -w, v);
                case "yz":
                    return (w, u, v);
                default:
                    return (u, v, w);
            }
        }

        /// <summary>
        /// Projects a 2D extrusion sketch point <c>(uMm, vMm)</c> onto the Revit 3D sketch plane
        /// (<c>xy</c>, <c>xz</c>, or <c>yz</c>) in millimeters, applying window <paramref name="sillMm"/>
        /// to vertical planes (<c>xz</c>/<c>yz</c>). For <c>xy</c>, sill offset is carried by
        /// extrusion <c>StartOffset</c>/<c>EndOffset</c>.
        /// </summary>
        internal static (double X, double Y, double Z) ProjectExtrusionSketchPoint3DMm(
            string plane, double uMm, double vMm, double sillMm)
        {
            switch ((plane ?? "xy").Trim().ToLowerInvariant())
            {
                case "xz":
                    return (uMm, 0.0, vMm + sillMm);
                case "yz":
                    return (0.0, uMm, vMm + sillMm);
                default:
                    return (uMm, vMm, 0.0);
            }
        }

        /// <summary>
        /// Projects a 2D blend contour point <c>(uMm, vMm)</c> at normal elevation <paramref name="wMm"/>
        /// onto 3D Revit coordinates in millimeters for <c>xy</c>, <c>xz</c>, or <c>yz</c>.
        /// </summary>
        internal static (double X, double Y, double Z) ProjectBlendSketchPoint3DMm(
            string plane, double uMm, double vMm, double wMm, double sillMm)
        {
            string p = (plane ?? "xy").Trim().ToLowerInvariant();
            double vAdj = p == "xy" ? vMm : (vMm + sillMm);
            double wAdj = p == "xy" ? (wMm + sillMm) : wMm;
            return MapPlaneUvw(p, uMm, vAdj, wAdj);
        }

        private static double WrapPos2Pi(double rad)
        {
            const double twoPi = 2.0 * Math.PI;
            double r = rad % twoPi;
            if (r < 0.0) r += twoPi;
            return r;
        }

        /// <summary>
        /// Validates a 3-point circular arc <c>(start, mid, end)</c> in 2D sketch-plane mm:
        /// checks finite coordinates, minimum chord/sub-chord length (protecting against Revit's
        /// ShortCurveTolerance and coincident endpoints), sagitta sanity (marking near-collinear
        /// micro-arcs via <paramref name="isCollinear"/> so callers can cleanly emit a line),
        /// and computes exact radius and signed sweep angle (CCW positive, CW negative).
        /// </summary>
        internal static bool ValidateArcSegment2D(
            double su, double sv,
            double mu, double mv,
            double eu, double ev,
            double minChordMm,
            double minSagittaMm,
            out double radiusMm,
            out double sweepDeg,
            out bool isCollinear,
            out string error)
        {
            radiusMm = 0.0;
            sweepDeg = 0.0;
            isCollinear = false;
            error = null;

            if (double.IsNaN(su) || double.IsInfinity(su) ||
                double.IsNaN(sv) || double.IsInfinity(sv) ||
                double.IsNaN(mu) || double.IsInfinity(mu) ||
                double.IsNaN(mv) || double.IsInfinity(mv) ||
                double.IsNaN(eu) || double.IsInfinity(eu) ||
                double.IsNaN(ev) || double.IsInfinity(ev))
            {
                error = "arc contains non-finite coordinates";
                return false;
            }

            double dx = eu - su;
            double dy = ev - sv;
            double chord = Math.Sqrt(dx * dx + dy * dy);
            if (chord < minChordMm)
            {
                error = $"arc chord ({chord:F3} mm) is shorter than minimum ({minChordMm:F3} mm)";
                return false;
            }

            double dStartMid = Math.Sqrt((mu - su) * (mu - su) + (mv - sv) * (mv - sv));
            double dMidEnd = Math.Sqrt((eu - mu) * (eu - mu) + (ev - mv) * (ev - mv));
            if (dStartMid < minChordMm || dMidEnd < minChordMm)
            {
                error = "arc midpoint coincides with an endpoint";
                return false;
            }

            double cross2 = dx * (mv - sv) - dy * (mu - su);
            double sagitta = Math.Abs(cross2) / chord;
            if (sagitta < minSagittaMm)
            {
                isCollinear = true;
                return true;
            }

            double ax = su, ay = sv;
            double bx = mu, by = mv;
            double cxp = eu, cyp = ev;
            double d = 2.0 * (ax * (by - cyp) + bx * (cyp - ay) + cxp * (ay - by));
            if (Math.Abs(d) < 1e-9)
            {
                isCollinear = true;
                return true;
            }

            double a2 = ax * ax + ay * ay;
            double b2 = bx * bx + by * by;
            double c2 = cxp * cxp + cyp * cyp;
            double centerU = (a2 * (by - cyp) + b2 * (cyp - ay) + c2 * (ay - by)) / d;
            double centerV = (a2 * (cxp - bx) + b2 * (ax - cxp) + c2 * (bx - ax)) / d;
            double r = Math.Sqrt((ax - centerU) * (ax - centerU) + (ay - centerV) * (ay - centerV));
            if (double.IsNaN(r) || double.IsInfinity(r) || r < minChordMm * 0.5 || r > 1e9)
            {
                error = $"arc circumradius ({r:F3} mm) is out of valid bounds";
                return false;
            }

            double aStart = Math.Atan2(sv - centerV, su - centerU);
            double aMid = Math.Atan2(mv - centerV, mu - centerU);
            double aEnd = Math.Atan2(ev - centerV, eu - centerU);
            double dMidCcw = WrapPos2Pi(aMid - aStart);
            double dEndCcw = WrapPos2Pi(aEnd - aStart);
            double sweepRad = dMidCcw < dEndCcw ? dEndCcw : -(2.0 * Math.PI - dEndCcw);
            double sDeg = sweepRad * 180.0 / Math.PI;
            if (Math.Abs(sDeg) < 1e-3 || Math.Abs(sDeg) >= 359.999)
            {
                error = $"arc sweep ({sDeg:F3} deg) is degenerate";
                return false;
            }

            radiusMm = r;
            sweepDeg = sDeg;
            return true;
        }

        /// <summary>
        /// Splits a full 360-degree circle into two 180-degree CCW circular arcs so Revit
        /// <c>Arc.Create(start, end, mid)</c> never receives coincident endpoints.
        /// </summary>
        internal static List<EvaluatedSketchCurve2D> SplitCircleToTwoArcs2D(
            double cu, double cv, double radiusMm, double minRadiusMm = 0.5)
        {
            if (double.IsNaN(cu) || double.IsInfinity(cu) ||
                double.IsNaN(cv) || double.IsInfinity(cv) ||
                double.IsNaN(radiusMm) || double.IsInfinity(radiusMm) ||
                radiusMm < minRadiusMm)
            {
                return null;
            }

            return new List<EvaluatedSketchCurve2D>(2)
            {
                new EvaluatedSketchCurve2D
                {
                    Kind = "arc",
                    StartU = cu + radiusMm,
                    StartV = cv,
                    MidU = cu,
                    MidV = cv + radiusMm,
                    EndU = cu - radiusMm,
                    EndV = cv,
                    TurnDeg = 180.0
                },
                new EvaluatedSketchCurve2D
                {
                    Kind = "arc",
                    StartU = cu - radiusMm,
                    StartV = cv,
                    MidU = cu,
                    MidV = cv - radiusMm,
                    EndU = cu + radiusMm,
                    EndV = cv,
                    TurnDeg = 180.0
                }
            };
        }

        internal enum RevitArcBuildKind
        {
            Invalid,
            LineFallback,
            Arc
        }

        /// <summary>
        /// Pure-managed decision helper for Revit <c>CurveArray</c> construction: classifies an
        /// evaluated 2D circular arc as <see cref="RevitArcBuildKind.Arc"/> (safe for
        /// <c>Arc.Create(p0, p1, pm)</c>), <see cref="RevitArcBuildKind.LineFallback"/> (chord
        /// exceeds <paramref name="shortTolMm"/> so <c>Line.CreateBound(p0, p1)</c> is valid,
        /// but either sub-chord is &lt;= <paramref name="shortTolMm"/> or the arc is near-collinear),
        /// or <see cref="RevitArcBuildKind.Invalid"/> (non-finite or chord &lt;= <paramref name="shortTolMm"/>).
        /// </summary>
        internal static RevitArcBuildKind ClassifyArcForRevit(
            double su, double sv,
            double mu, double mv,
            double eu, double ev,
            double shortTolMm,
            out string error)
        {
            error = null;
            if (double.IsNaN(su) || double.IsInfinity(su) ||
                double.IsNaN(sv) || double.IsInfinity(sv) ||
                double.IsNaN(mu) || double.IsInfinity(mu) ||
                double.IsNaN(mv) || double.IsInfinity(mv) ||
                double.IsNaN(eu) || double.IsInfinity(eu) ||
                double.IsNaN(ev) || double.IsInfinity(ev))
            {
                error = "arc contains non-finite coordinates";
                return RevitArcBuildKind.Invalid;
            }

            double dx = eu - su;
            double dy = ev - sv;
            double chord = Math.Sqrt(dx * dx + dy * dy);
            if (chord <= shortTolMm)
            {
                error = $"arc chord ({chord:F3} mm) is shorter than ShortCurveTolerance ({shortTolMm:F3} mm)";
                return RevitArcBuildKind.Invalid;
            }

            double dStartMid = Math.Sqrt((mu - su) * (mu - su) + (mv - sv) * (mv - sv));
            double dMidEnd = Math.Sqrt((eu - mu) * (eu - mu) + (ev - mv) * (ev - mv));
            if (dStartMid <= shortTolMm || dMidEnd <= shortTolMm)
            {
                return RevitArcBuildKind.LineFallback;
            }

            if (!ValidateArcSegment2D(
                su, sv, mu, mv, eu, ev,
                minChordMm: shortTolMm,
                minSagittaMm: Math.Max(1e-3, shortTolMm * 0.1),
                out _, out _, out bool isCollinear, out error))
            {
                return RevitArcBuildKind.Invalid;
            }

            return isCollinear ? RevitArcBuildKind.LineFallback : RevitArcBuildKind.Arc;
        }

        /// <summary>
        /// Exact signed area (mm^2) of a closed 2D curve loop made of lines, circular arcs,
        /// and elliptical arcs via Green's theorem: polygonal chord shoelace plus exact circular
        /// segment areas <c>0.5 * R^2 * (theta - sin(theta))</c> and elliptical segment areas
        /// <c>0.5 * Rx * Ry * (dTheta - sin(dTheta))</c>. Positive = CCW, negative = CW.
        /// </summary>
        internal static double ComputeExactCurveLoopSignedAreaMm2(IReadOnlyList<EvaluatedSketchCurve2D> loop)
        {
            if (loop == null || loop.Count == 0)
                return 0.0;

            double area = 0.0;
            foreach (var c in loop)
            {
                area += 0.5 * (c.StartU * c.EndV - c.EndU * c.StartV);
                if (c.Kind == "arc")
                {
                    if (ValidateArcSegment2D(
                        c.StartU, c.StartV, c.MidU, c.MidV, c.EndU, c.EndV,
                        minChordMm: 1e-4, minSagittaMm: 1e-6,
                        out double r, out double sweepDeg, out bool isCollinear, out _) && !isCollinear)
                    {
                        double theta = sweepDeg * Math.PI / 180.0;
                        area += 0.5 * r * r * (theta - Math.Sin(theta));
                    }
                }
                else if (c.Kind == "elliptical_arc" && c.RxMm > 0.0 && c.RyMm > 0.0)
                {
                    double dTheta = (c.EndDeg - c.StartDeg) * Math.PI / 180.0;
                    if (!double.IsNaN(dTheta) && !double.IsInfinity(dTheta) && Math.Abs(dTheta) > 1e-9)
                    {
                        area += 0.5 * c.RxMm * c.RyMm * (dTheta - Math.Sin(dTheta));
                    }
                }
            }
            return area;
        }

        /// <summary>
        /// Pure-managed exact cross-section net area (mm^2, outer minus void/hole loops) and
        /// extrusion volume (mm^3) for an <see cref="EvaluatedPolygonExtrusion"/>.
        /// </summary>
        internal static bool TryComputeExtrusionAreaAndVolumeMm(
            EvaluatedPolygonExtrusion evalPoly,
            out double netAreaMm2,
            out double volumeMm3)
        {
            netAreaMm2 = 0.0;
            volumeMm3 = 0.0;
            if (evalPoly == null)
                return false;
            double depthMm = Math.Abs(evalPoly.ToMm - evalPoly.FromMm);
            if (depthMm <= 1e-6)
                return false;

            if (evalPoly.HasExactCurves)
            {
                double outerArea = Math.Abs(ComputeExactCurveLoopSignedAreaMm2(evalPoly.CurveLoops[0]));
                double holesArea = 0.0;
                for (int i = 1; i < evalPoly.CurveLoops.Count; i++)
                    holesArea += Math.Abs(ComputeExactCurveLoopSignedAreaMm2(evalPoly.CurveLoops[i]));
                netAreaMm2 = outerArea - holesArea;
            }
            else if (evalPoly.LoopsMm != null && evalPoly.LoopsMm.Count > 0)
            {
                double outerArea = Math.Abs(SignedArea2D(evalPoly.LoopsMm[0]));
                double holesArea = 0.0;
                for (int i = 1; i < evalPoly.LoopsMm.Count; i++)
                    holesArea += Math.Abs(SignedArea2D(evalPoly.LoopsMm[i]));
                netAreaMm2 = outerArea - holesArea;
            }
            else
            {
                return false;
            }

            if (netAreaMm2 <= 1e-3)
                return false;
            volumeMm3 = netAreaMm2 * depthMm;
            return true;
        }

        private static List<(double U, double V)> SampleEvaluatedLoopDense2D(List<EvaluatedSketchCurve2D> loop)
        {
            var pts = new List<(double U, double V)>();
            foreach (var c in loop)
            {
                pts.Add((c.StartU, c.StartV));
                if (c.Kind == "arc")
                {
                    if (ValidateArcSegment2D(
                        c.StartU, c.StartV, c.MidU, c.MidV, c.EndU, c.EndV,
                        minChordMm: 1e-4, minSagittaMm: 1e-6,
                        out double r, out double sweepDeg, out bool isCollinear, out _) && !isCollinear)
                    {
                        double dx = c.EndU - c.StartU;
                        double dy = c.EndV - c.StartV;
                        double chord = Math.Sqrt(dx * dx + dy * dy);
                        double theta = sweepDeg * Math.PI / 180.0;
                        double half = theta * 0.5;
                        double lx = -dy / chord;
                        double ly = dx / chord;
                        double dLeft = Math.Abs(Math.Abs(half) - Math.PI * 0.5) < 1e-9
                            ? 0.0
                            : (chord * 0.5) / Math.Tan(half);
                        double cx = 0.5 * (c.StartU + c.EndU) + lx * dLeft;
                        double cy = 0.5 * (c.StartV + c.EndV) + ly * dLeft;
                        double a0 = Math.Atan2(c.StartV - cy, c.StartU - cx);
                        const int steps = 16;
                        for (int k = 1; k < steps; k++)
                        {
                            double a = a0 + theta * (k / (double)steps);
                            pts.Add((cx + r * Math.Cos(a), cy + r * Math.Sin(a)));
                        }
                    }
                    else
                    {
                        pts.Add((c.MidU, c.MidV));
                    }
                }
                else if (c.Kind == "elliptical_arc")
                {
                    const int steps = 16;
                    for (int k = 1; k < steps; k++)
                    {
                        double a = c.StartDeg + (c.EndDeg - c.StartDeg) * (k / (double)steps);
                        pts.Add(EvalEllipsePoint2D(c.CenterU, c.CenterV, c.RxMm, c.RyMm, c.RotationDeg, a));
                    }
                }
            }
            return pts;
        }

        private static bool TryParseCurveSegmentList(
            IList<object> curveList,
            IEnumerable<string> known,
            IReadOnlyDictionary<string, double> varsMm,
            out List<EvaluatedSketchCurve2D> rawCurves,
            out string errorReason)
        {
            rawCurves = new List<EvaluatedSketchCurve2D>();
            errorReason = null;
            if (curveList == null || curveList.Count == 0)
            {
                errorReason = "empty curve segment list";
                return false;
            }

            foreach (var item in curveList)
            {
                if (!(item is Dictionary<string, object> cd))
                {
                    errorReason = "invalid curve segment entry";
                    return false;
                }
                string ctype = (JsonCodec.GetString(cd, "type", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                if (ctype == "line")
                {
                    if (!cd.TryGetValue("start", out var sObj) || !cd.TryGetValue("end", out var eObj) ||
                        !TryEvalPt2(sObj, known, varsMm, out double su, out double sv) ||
                        !TryEvalPt2(eObj, known, varsMm, out double eu, out double ev))
                    {
                        errorReason = "failed evaluating line segment endpoints";
                        return false;
                    }
                    if (Math.Sqrt((eu - su) * (eu - su) + (ev - sv) * (ev - sv)) > 1e-4)
                    {
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "line",
                            StartU = su,
                            StartV = sv,
                            EndU = eu,
                            EndV = ev,
                            MidU = 0.5 * (su + eu),
                            MidV = 0.5 * (sv + ev)
                        });
                    }
                }
                else if (ctype == "arc")
                {
                    if (!cd.TryGetValue("start", out var sObj) || !cd.TryGetValue("end", out var eObj) ||
                        !TryEvalPt2(sObj, known, varsMm, out double su, out double sv) ||
                        !TryEvalPt2(eObj, known, varsMm, out double eu, out double ev))
                    {
                        errorReason = "failed evaluating arc endpoints";
                        return false;
                    }
                    double mu, mv, turnDeg = 0.0;
                    bool hasArcGeom = false;
                    if (cd.TryGetValue("turn_deg", out var tObj) && TryEvalRawExpr(tObj, known, varsMm, out turnDeg) && Math.Abs(turnDeg) > 1e-4)
                    {
                        if (!TryComputeArcMidpoint2D(su, sv, eu, ev, turnDeg, out mu, out mv))
                        {
                            errorReason = "degenerate circular arc segment";
                            return false;
                        }
                        hasArcGeom = true;
                    }
                    else if (cd.TryGetValue("mid", out var mObj) && TryEvalPt2(mObj, known, varsMm, out mu, out mv))
                    {
                        hasArcGeom = true;
                    }
                    else
                    {
                        mu = 0.5 * (su + eu);
                        mv = 0.5 * (sv + ev);
                    }

                    if (!hasArcGeom)
                    {
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "line",
                            StartU = su,
                            StartV = sv,
                            EndU = eu,
                            EndV = ev,
                            MidU = mu,
                            MidV = mv
                        });
                        continue;
                    }

                    if (!ValidateArcSegment2D(
                        su, sv, mu, mv, eu, ev,
                        minChordMm: 1e-3, minSagittaMm: 1e-4,
                        out _, out double resolvedSweepDeg, out bool isCollinear, out string arcErr))
                    {
                        errorReason = arcErr ?? "invalid circular arc segment";
                        return false;
                    }

                    if (isCollinear)
                    {
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "line",
                            StartU = su,
                            StartV = sv,
                            EndU = eu,
                            EndV = ev,
                            MidU = 0.5 * (su + eu),
                            MidV = 0.5 * (sv + ev)
                        });
                    }
                    else
                    {
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "arc",
                            StartU = su,
                            StartV = sv,
                            EndU = eu,
                            EndV = ev,
                            MidU = mu,
                            MidV = mv,
                            TurnDeg = Math.Abs(turnDeg) > 1e-4 ? turnDeg : resolvedSweepDeg
                        });
                    }
                }
                else if (ctype == "circle")
                {
                    object cObj = cd.TryGetValue("center", out var c1) ? c1 : (cd.TryGetValue("centre", out var c2) ? c2 : null);
                    if (!TryEvalPt2(cObj, known, varsMm, out double cu, out double cv) ||
                        !cd.TryGetValue("radius", out var rObj) ||
                        !TryEvalRawExpr(rObj, known, varsMm, out double r))
                    {
                        errorReason = "invalid circle center or radius";
                        return false;
                    }
                    var split = SplitCircleToTwoArcs2D(cu, cv, r, minRadiusMm: 0.1);
                    if (split == null)
                    {
                        errorReason = "circle radius is too small or non-finite";
                        return false;
                    }
                    rawCurves.AddRange(split);
                }
                else if (ctype == "elliptical_arc")
                {
                    object cObj = cd.TryGetValue("center", out var c1) ? c1 : (cd.TryGetValue("centre", out var c2) ? c2 : null);
                    if (!TryEvalPt2(cObj, known, varsMm, out double cu, out double cv) ||
                        !cd.TryGetValue("rx", out var rxObj) || !TryEvalRawExpr(rxObj, known, varsMm, out double rx) || rx <= 0.1 ||
                        !cd.TryGetValue("ry", out var ryObj) || !TryEvalRawExpr(ryObj, known, varsMm, out double ry) || ry <= 0.1)
                    {
                        errorReason = "invalid elliptical_arc center or semi-axes";
                        return false;
                    }
                    double rotDeg = 0.0;
                    if (cd.TryGetValue("rotation_deg", out var rotObj))
                        TryEvalRawExpr(rotObj, known, varsMm, out rotDeg);
                    double sDeg = 0.0, eDeg = 360.0;
                    if (cd.TryGetValue("start_deg", out var sdObj))
                        TryEvalRawExpr(sdObj, known, varsMm, out sDeg);
                    if (cd.TryGetValue("end_deg", out var edObj))
                        TryEvalRawExpr(edObj, known, varsMm, out eDeg);
                    double span = eDeg - sDeg;
                    if (Math.Abs(span) < 1e-4)
                    {
                        errorReason = "degenerate elliptical_arc sweep";
                        return false;
                    }
                    if (Math.Abs(span) >= 359.5)
                    {
                        double midDeg = sDeg + span * 0.5;
                        var p0 = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, sDeg);
                        var pm = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, midDeg);
                        var q1 = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, sDeg + span * 0.25);
                        var q3 = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, sDeg + span * 0.75);
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "elliptical_arc",
                            StartU = p0.U, StartV = p0.V, EndU = pm.U, EndV = pm.V, MidU = q1.U, MidV = q1.V,
                            CenterU = cu, CenterV = cv, RxMm = rx, RyMm = ry, RotationDeg = rotDeg, StartDeg = sDeg, EndDeg = midDeg
                        });
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "elliptical_arc",
                            StartU = pm.U, StartV = pm.V, EndU = p0.U, EndV = p0.V, MidU = q3.U, MidV = q3.V,
                            CenterU = cu, CenterV = cv, RxMm = rx, RyMm = ry, RotationDeg = rotDeg, StartDeg = midDeg, EndDeg = eDeg
                        });
                    }
                    else
                    {
                        var ps = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, sDeg);
                        var pe = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, eDeg);
                        var pm = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, 0.5 * (sDeg + eDeg));
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "elliptical_arc",
                            StartU = ps.U, StartV = ps.V, EndU = pe.U, EndV = pe.V, MidU = pm.U, MidV = pm.V,
                            CenterU = cu, CenterV = cv, RxMm = rx, RyMm = ry, RotationDeg = rotDeg, StartDeg = sDeg, EndDeg = eDeg
                        });
                    }
                }
                else
                {
                    errorReason = $"unsupported sketch curve type '{ctype}'";
                    return false;
                }
            }

            if (rawCurves.Count < 2)
            {
                errorReason = "curve loop requires at least 2 curve segments";
                return false;
            }
            return true;
        }

        private static bool TryChainSegmentsIntoClosedLoops(
            List<EvaluatedSketchCurve2D> rawCurves,
            out List<List<EvaluatedSketchCurve2D>> loops,
            out string errorReason)
        {
            loops = new List<List<EvaluatedSketchCurve2D>>();
            errorReason = null;
            if (rawCurves == null || rawCurves.Count < 2)
            {
                errorReason = "insufficient curve segments to form a closed loop";
                return false;
            }

            const double exactTol = 1e-3;
            const double snapTol = 0.5;
            var used = new bool[rawCurves.Count];

            for (int startIdx = 0; startIdx < rawCurves.Count; startIdx++)
            {
                if (used[startIdx]) continue;
                used[startIdx] = true;
                var ordered = new List<EvaluatedSketchCurve2D> { rawCurves[startIdx] };
                double headU = rawCurves[startIdx].StartU, headV = rawCurves[startIdx].StartV;
                double tailU = rawCurves[startIdx].EndU, tailV = rawCurves[startIdx].EndV;
                bool closed = false;

                while (true)
                {
                    double closeGap = Math.Sqrt((tailU - headU) * (tailU - headU) + (tailV - headV) * (tailV - headV));
                    if (ordered.Count >= 2 && closeGap <= exactTol)
                    {
                        closed = true;
                        break;
                    }

                    int exactIdx = -1; bool exactRev = false; double exactDist = double.MaxValue;
                    int fuzzyIdx = -1; bool fuzzyRev = false; double fuzzyDist = double.MaxValue;
                    for (int j = 0; j < rawCurves.Count; j++)
                    {
                        if (used[j]) continue;
                        var c = rawCurves[j];
                        double dFwd = Math.Sqrt((c.StartU - tailU) * (c.StartU - tailU) + (c.StartV - tailV) * (c.StartV - tailV));
                        if (dFwd <= exactTol && dFwd < exactDist) { exactDist = dFwd; exactIdx = j; exactRev = false; }
                        if (dFwd <= snapTol && dFwd < fuzzyDist) { fuzzyDist = dFwd; fuzzyIdx = j; fuzzyRev = false; }
                        double dRev = Math.Sqrt((c.EndU - tailU) * (c.EndU - tailU) + (c.EndV - tailV) * (c.EndV - tailV));
                        if (dRev <= exactTol && dRev < exactDist) { exactDist = dRev; exactIdx = j; exactRev = true; }
                        if (dRev <= snapTol && dRev < fuzzyDist) { fuzzyDist = dRev; fuzzyIdx = j; fuzzyRev = true; }
                    }

                    if (exactIdx >= 0)
                    {
                        used[exactIdx] = true;
                        var nextSeg = exactRev ? rawCurves[exactIdx].Reversed() : rawCurves[exactIdx];
                        tailU = nextSeg.EndU;
                        tailV = nextSeg.EndV;
                        ordered.Add(nextSeg);
                        continue;
                    }

                    if (ordered.Count >= 2 && closeGap <= snapTol)
                    {
                        closed = true;
                        break;
                    }

                    if (fuzzyIdx >= 0)
                    {
                        used[fuzzyIdx] = true;
                        var nextSeg = fuzzyRev ? rawCurves[fuzzyIdx].Reversed() : rawCurves[fuzzyIdx];
                        tailU = nextSeg.EndU;
                        tailV = nextSeg.EndV;
                        ordered.Add(nextSeg);
                    }
                    else
                    {
                        break;
                    }
                }

                if (!closed)
                {
                    errorReason = "curve loop is open";
                    return false;
                }
                double area = ComputeExactCurveLoopSignedAreaMm2(ordered);
                if (Math.Abs(area) < 1e-3)
                {
                    errorReason = "degenerate zero-area curve loop";
                    return false;
                }
                loops.Add(ordered);
            }

            return loops.Count > 0;
        }

        private static List<EvaluatedSketchCurve2D> OrientCurveLoop(List<EvaluatedSketchCurve2D> loop, bool wantCcw)
        {
            double area = ComputeExactCurveLoopSignedAreaMm2(loop);
            if ((wantCcw && area < 0.0) || (!wantCcw && area > 0.0))
            {
                var rev = new List<EvaluatedSketchCurve2D>(loop.Count);
                for (int i = loop.Count - 1; i >= 0; i--)
                    rev.Add(loop[i].Reversed());
                return rev;
            }
            return loop;
        }

        internal static bool TryParseExtrusionCurveLoops(
            object curvesObj,
            object voidLoopsObj,
            object holesObj,
            IEnumerable<string> known,
            IReadOnlyDictionary<string, double> varsMm,
            out List<List<EvaluatedSketchCurve2D>> curveLoops,
            out string errorReason)
        {
            curveLoops = null;
            errorReason = null;
            if (!(curvesObj is IList<object> curveList) || curveList.Count == 0)
            {
                errorReason = "missing curves list";
                return false;
            }

            if (!TryParseCurveSegmentList(curveList, known, varsMm, out var rawOuter, out errorReason))
                return false;
            if (!TryChainSegmentsIntoClosedLoops(rawOuter, out var outerCandidates, out errorReason))
                return false;

            // Sort candidate loops from `curves` by descending area so outer loop is first
            outerCandidates.Sort((a, b) =>
                Math.Abs(ComputeExactCurveLoopSignedAreaMm2(b)).CompareTo(Math.Abs(ComputeExactCurveLoopSignedAreaMm2(a))));

            var resultLoops = new List<List<EvaluatedSketchCurve2D>>
            {
                OrientCurveLoop(outerCandidates[0], wantCcw: true)
            };
            for (int i = 1; i < outerCandidates.Count; i++)
                resultLoops.Add(OrientCurveLoop(outerCandidates[i], wantCcw: false));

            if (voidLoopsObj is IList<object> vLoopsList && vLoopsList.Count > 0)
            {
                foreach (var vlObj in vLoopsList)
                {
                    if (!(vlObj is IList<object> vlSegs) || vlSegs.Count == 0)
                    {
                        errorReason = "empty void_loops entry";
                        return false;
                    }
                    if (!TryParseCurveSegmentList(vlSegs, known, varsMm, out var rawVoid, out errorReason))
                        return false;
                    if (!TryChainSegmentsIntoClosedLoops(rawVoid, out var voidChained, out errorReason))
                        return false;
                    foreach (var vc in voidChained)
                        resultLoops.Add(OrientCurveLoop(vc, wantCcw: false));
                }
            }
            else if (resultLoops.Count == 1 && holesObj is IList<object> holesList && holesList.Count > 0)
            {
                foreach (var hObj in holesList)
                {
                    if (hObj is IList<object> hPtsRaw)
                    {
                        var hPts = EvalLoop2D(hPtsRaw, known, varsMm);
                        if (hPts != null && hPts.Count >= 3)
                        {
                            var hCurves = new List<EvaluatedSketchCurve2D>(hPts.Count);
                            for (int i = 0; i < hPts.Count; i++)
                            {
                                var a = hPts[i];
                                var b = hPts[(i + 1) % hPts.Count];
                                if (Math.Sqrt((b.U - a.U) * (b.U - a.U) + (b.V - a.V) * (b.V - a.V)) > 1e-4)
                                {
                                    hCurves.Add(new EvaluatedSketchCurve2D
                                    {
                                        Kind = "line",
                                        StartU = a.U, StartV = a.V, EndU = b.U, EndV = b.V,
                                        MidU = 0.5 * (a.U + b.U), MidV = 0.5 * (a.V + b.V)
                                    });
                                }
                            }
                            if (hCurves.Count >= 3)
                                resultLoops.Add(OrientCurveLoop(hCurves, wantCcw: false));
                        }
                    }
                }
            }

            curveLoops = resultLoops;
            return true;
        }

        private static bool TryEvalRawExpr(object raw, IEnumerable<string> knownNames, IReadOnlyDictionary<string, double> varsMm, out double value)
        {
            value = 0.0;
            if (raw == null) return false;
            try
            {
                if (raw is string s)
                {
                    if (string.IsNullOrWhiteSpace(s)) return false;
                    value = Evaluate(Parse(s.Trim(), knownNames), varsMm);
                    return !double.IsNaN(value) && !double.IsInfinity(value);
                }
                value = Convert.ToDouble(raw, CultureInfo.InvariantCulture);
                return !double.IsNaN(value) && !double.IsInfinity(value);
            }
            catch
            {
                return false;
            }
        }

        private static List<(double U, double V)> EvalLoop2D(IList<object> rawPts, IEnumerable<string> knownNames, IReadOnlyDictionary<string, double> varsMm)
        {
            if (rawPts == null || rawPts.Count < 3) return null;
            var pts = new List<(double U, double V)>(rawPts.Count);
            foreach (var item in rawPts)
            {
                if (!(item is IList<object> pair) || pair.Count < 2)
                    return null;
                if (!TryEvalRawExpr(pair[0], knownNames, varsMm, out double u) ||
                    !TryEvalRawExpr(pair[1], knownNames, varsMm, out double v))
                    return null;
                pts.Add((u, v));
            }
            return pts.Count >= 3 ? pts : null;
        }

        internal static bool TryEvaluatePolygonExtrusion(
            Dictionary<string, object> fd,
            IReadOnlyDictionary<string, double> varsMm,
            out EvaluatedPolygonExtrusion result)
        {
            result = null;
            if (fd == null) return false;
            if (!fd.TryGetValue("from", out var fromObj) || !fd.TryGetValue("to", out var toObj))
                return false;

            var known = varsMm != null ? varsMm.Keys.ToList() : new List<string>();
            if (!TryEvalRawExpr(fromObj, known, varsMm, out double fromMm) ||
                !TryEvalRawExpr(toObj, known, varsMm, out double toMm))
                return false;
            if (Math.Abs(toMm - fromMm) < 0.1)
                return false;

            double w0 = Math.Min(fromMm, toMm);
            double w1 = Math.Max(fromMm, toMm);
            string plane = (JsonCodec.GetString(fd, "plane", "xy") ?? "xy").Trim().ToLowerInvariant();
            if (plane != "xy" && plane != "xz" && plane != "yz")
                return false;

            fd.TryGetValue("curves", out var curvesObj);
            fd.TryGetValue("void_loops", out var voidLoopsObj);
            fd.TryGetValue("holes", out var holesObj);
            List<List<EvaluatedSketchCurve2D>> parsedCurveLoops = null;
            bool hasCurveLoops = curvesObj != null &&
                TryParseExtrusionCurveLoops(curvesObj, voidLoopsObj, holesObj, known, varsMm, out parsedCurveLoops, out _);

            List<List<(double U, double V)>> loops = new List<List<(double U, double V)>>();
            if (fd.TryGetValue("profile", out var profObj) && profObj is IList<object> profList && profList.Count >= 3)
            {
                var outer = EvalLoop2D(profList, known, varsMm);
                if (outer != null)
                {
                    loops.Add(outer);
                    if (holesObj is IList<object> holesList)
                    {
                        foreach (var hObj in holesList)
                        {
                            if (hObj is IList<object> hList)
                            {
                                var hLoop = EvalLoop2D(hList, known, varsMm);
                                if (hLoop != null)
                                    loops.Add(hLoop);
                            }
                        }
                    }
                }
            }

            if (!hasCurveLoops && loops.Count == 0)
                return false;

            if (hasCurveLoops && loops.Count == 0)
            {
                foreach (var cl in parsedCurveLoops)
                    loops.Add(SampleEvaluatedLoopDense2D(cl));
            }

            double minX = double.MaxValue, maxX = double.MinValue;
            double minY = double.MaxValue, maxY = double.MinValue;
            double minZ = double.MaxValue, maxZ = double.MinValue;
            var bboxPts = hasCurveLoops ? SampleEvaluatedLoopDense2D(parsedCurveLoops[0]) : loops[0];
            foreach (var pt in bboxPts)
            {
                foreach (double w in new[] { w0, w1 })
                {
                    var (x, y, z) = MapPlaneUvw(plane, pt.U, pt.V, w);
                    if (x < minX) minX = x;
                    if (x > maxX) maxX = x;
                    if (y < minY) minY = y;
                    if (y > maxY) maxY = y;
                    if (z < minZ) minZ = z;
                    if (z > maxZ) maxZ = z;
                }
            }

            result = new EvaluatedPolygonExtrusion
            {
                Plane = plane,
                LoopsMm = loops,
                CurveLoops = hasCurveLoops ? parsedCurveLoops : null,
                FromMm = w0,
                ToMm = w1,
                MinXMm = minX,
                MaxXMm = maxX,
                MinYMm = minY,
                MaxYMm = maxY,
                MinZMm = minZ,
                MaxZMm = maxZ
            };
            return true;
        }

        internal sealed class EvaluatedSketchCurve2D
        {
            public string Kind { get; set; } = "line"; // "line" | "arc" | "elliptical_arc"
            public double StartU { get; set; }
            public double StartV { get; set; }
            public double EndU { get; set; }
            public double EndV { get; set; }
            public double MidU { get; set; }
            public double MidV { get; set; }
            public double TurnDeg { get; set; }
            public double CenterU { get; set; }
            public double CenterV { get; set; }
            public double RxMm { get; set; }
            public double RyMm { get; set; }
            public double RotationDeg { get; set; }
            public double StartDeg { get; set; }
            public double EndDeg { get; set; }

            public EvaluatedSketchCurve2D Reversed()
            {
                if (Kind == "arc")
                {
                    return new EvaluatedSketchCurve2D
                    {
                        Kind = "arc",
                        StartU = EndU,
                        StartV = EndV,
                        EndU = StartU,
                        EndV = StartV,
                        MidU = MidU,
                        MidV = MidV,
                        TurnDeg = -TurnDeg
                    };
                }
                if (Kind == "elliptical_arc")
                {
                    return new EvaluatedSketchCurve2D
                    {
                        Kind = "elliptical_arc",
                        StartU = EndU,
                        StartV = EndV,
                        EndU = StartU,
                        EndV = StartV,
                        MidU = MidU,
                        MidV = MidV,
                        CenterU = CenterU,
                        CenterV = CenterV,
                        RxMm = RxMm,
                        RyMm = RyMm,
                        RotationDeg = RotationDeg,
                        StartDeg = EndDeg,
                        EndDeg = StartDeg
                    };
                }
                return new EvaluatedSketchCurve2D
                {
                    Kind = "line",
                    StartU = EndU,
                    StartV = EndV,
                    EndU = StartU,
                    EndV = StartV,
                    MidU = MidU,
                    MidV = MidV
                };
            }
        }

        internal sealed class EvaluatedBlend
        {
            public string Plane { get; set; } = "xy";
            public List<EvaluatedSketchCurve2D> BottomCurves { get; set; } = new List<EvaluatedSketchCurve2D>();
            public List<EvaluatedSketchCurve2D> TopCurves { get; set; } = new List<EvaluatedSketchCurve2D>();
            public double BottomMm { get; set; }
            public double TopMm { get; set; }
            public double MinXMm { get; set; }
            public double MaxXMm { get; set; }
            public double MinYMm { get; set; }
            public double MaxYMm { get; set; }
            public double MinZMm { get; set; }
            public double MaxZMm { get; set; }
        }

        internal sealed class BlendPlaneSpecFt
        {
            public double BottomWMm { get; set; }
            public double TopWMm { get; set; }
            public double OriginXFt { get; set; }
            public double OriginYFt { get; set; }
            public double OriginZFt { get; set; }
            public double SeparationFt { get; set; }
        }

        /// <summary>
        /// Computes strictly distinct bottom (sketchPlane) and top plane coordinates in feet for
        /// <c>FamilyCreate.NewBlend</c>. Placing topProfile at <see cref="BlendPlaneSpecFt.TopWMm"/>
        /// prevents Revit 2024's "Unexpected internal error: code 1" when both profiles share an elevation.
        /// </summary>
        internal static BlendPlaneSpecFt ComputeBlendPlaneSpecFt(string plane, double bottomMm, double topMm, double sillMm)
        {
            const double mmToFt = 1.0 / 304.8;
            string p = (plane ?? "xy").Trim().ToLowerInvariant();
            double bW = Math.Min(bottomMm, topMm);
            double tW = Math.Max(bottomMm, topMm);
            if (p == "xy")
            {
                bW += sillMm;
                tW += sillMm;
            }
            var (ox, oy, oz) = MapPlaneUvw(p, 0.0, 0.0, bW);
            return new BlendPlaneSpecFt
            {
                BottomWMm = bW,
                TopWMm = tW,
                OriginXFt = ox * mmToFt,
                OriginYFt = oy * mmToFt,
                OriginZFt = oz * mmToFt,
                SeparationFt = (tW - bW) * mmToFt
            };
        }

        internal static (double U, double V) EvalEllipsePoint2D(double cu, double cv, double rx, double ry, double rotDeg, double angDeg)
        {
            double rot = rotDeg * Math.PI / 180.0;
            double ang = angDeg * Math.PI / 180.0;
            double lx = rx * Math.Cos(ang);
            double ly = ry * Math.Sin(ang);
            double cr = Math.Cos(rot);
            double sr = Math.Sin(rot);
            return (cu + lx * cr - ly * sr, cv + lx * sr + ly * cr);
        }

        internal static bool TryComputeArcMidpoint2D(
            double su, double sv, double eu, double ev, double turnDeg,
            out double mu, out double mv)
        {
            mu = 0.5 * (su + eu);
            mv = 0.5 * (sv + ev);
            double dx = eu - su;
            double dy = ev - sv;
            double chord = Math.Sqrt(dx * dx + dy * dy);
            if (chord < 1e-6 || Math.Abs(turnDeg) < 1e-4 || Math.Abs(turnDeg) >= 359.999)
                return false;
            double theta = turnDeg * Math.PI / 180.0;
            double half = theta * 0.5;
            double lx = -dy / chord;
            double ly = dx / chord;
            double dLeft = Math.Abs(Math.Abs(half) - Math.PI * 0.5) < 1e-9
                ? 0.0
                : (chord * 0.5) / Math.Tan(half);
            double cx = 0.5 * (su + eu) + lx * dLeft;
            double cy = 0.5 * (sv + ev) + ly * dLeft;
            double r = Math.Sqrt((su - cx) * (su - cx) + (sv - cy) * (sv - cy));
            double a0 = Math.Atan2(sv - cy, su - cx);
            double amid = a0 + half;
            mu = cx + r * Math.Cos(amid);
            mv = cy + r * Math.Sin(amid);
            return true;
        }

        private static bool TryEvalPt2(object raw, IEnumerable<string> known, IReadOnlyDictionary<string, double> varsMm, out double u, out double v)
        {
            u = 0.0;
            v = 0.0;
            if (!(raw is IList<object> arr) || arr.Count < 2)
                return false;
            return TryEvalRawExpr(arr[0], known, varsMm, out u) &&
                   TryEvalRawExpr(arr[1], known, varsMm, out v);
        }

        private static List<(double U, double V)> SampleEvaluatedLoop2D(List<EvaluatedSketchCurve2D> loop)
        {
            var pts = new List<(double U, double V)>();
            foreach (var c in loop)
            {
                pts.Add((c.StartU, c.StartV));
                if (c.Kind == "arc")
                {
                    pts.Add((c.MidU, c.MidV));
                }
                else if (c.Kind == "elliptical_arc")
                {
                    const int steps = 8;
                    for (int k = 1; k < steps; k++)
                    {
                        double a = c.StartDeg + (c.EndDeg - c.StartDeg) * (k / (double)steps);
                        pts.Add(EvalEllipsePoint2D(c.CenterU, c.CenterV, c.RxMm, c.RyMm, c.RotationDeg, a));
                    }
                }
            }
            return pts;
        }

        private static double SignedArea2D(List<(double U, double V)> pts)
        {
            double a2 = 0.0;
            for (int i = 0; i < pts.Count; i++)
            {
                var p0 = pts[i];
                var p1 = pts[(i + 1) % pts.Count];
                a2 += p0.U * p1.V - p1.U * p0.V;
            }
            return 0.5 * a2;
        }

        private static bool TryParseAndNormalizeBlendLoop(
            object curvesObj,
            object profileObj,
            IEnumerable<string> known,
            IReadOnlyDictionary<string, double> varsMm,
            out List<EvaluatedSketchCurve2D> normalizedLoop,
            out string errorReason)
        {
            normalizedLoop = null;
            errorReason = null;
            var rawCurves = new List<EvaluatedSketchCurve2D>();

            if (curvesObj is IList<object> curveList && curveList.Count > 0)
            {
                foreach (var item in curveList)
                {
                    if (!(item is Dictionary<string, object> cd))
                    {
                        errorReason = "invalid curve segment entry";
                        return false;
                    }
                    string ctype = (JsonCodec.GetString(cd, "type", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                    if (ctype == "line")
                    {
                        if (!cd.TryGetValue("start", out var sObj) || !cd.TryGetValue("end", out var eObj) ||
                            !TryEvalPt2(sObj, known, varsMm, out double su, out double sv) ||
                            !TryEvalPt2(eObj, known, varsMm, out double eu, out double ev))
                        {
                            errorReason = "failed evaluating line segment endpoints";
                            return false;
                        }
                        if (Math.Sqrt((eu - su) * (eu - su) + (ev - sv) * (ev - sv)) > 1e-4)
                        {
                            rawCurves.Add(new EvaluatedSketchCurve2D
                            {
                                Kind = "line",
                                StartU = su,
                                StartV = sv,
                                EndU = eu,
                                EndV = ev,
                                MidU = 0.5 * (su + eu),
                                MidV = 0.5 * (sv + ev)
                            });
                        }
                    }
                    else if (ctype == "arc")
                    {
                        if (!cd.TryGetValue("start", out var sObj) || !cd.TryGetValue("end", out var eObj) ||
                            !TryEvalPt2(sObj, known, varsMm, out double su, out double sv) ||
                            !TryEvalPt2(eObj, known, varsMm, out double eu, out double ev))
                        {
                            errorReason = "failed evaluating arc endpoints";
                            return false;
                        }
                        double mu, mv, turnDeg = 0.0;
                        if (cd.TryGetValue("turn_deg", out var tObj) && TryEvalRawExpr(tObj, known, varsMm, out turnDeg) && Math.Abs(turnDeg) > 1e-4)
                        {
                            if (!TryComputeArcMidpoint2D(su, sv, eu, ev, turnDeg, out mu, out mv))
                            {
                                errorReason = "degenerate circular arc segment";
                                return false;
                            }
                        }
                        else if (cd.TryGetValue("mid", out var mObj) && TryEvalPt2(mObj, known, varsMm, out mu, out mv))
                        {
                            if (!ValidateArcSegment2D(
                                su, sv, mu, mv, eu, ev,
                                minChordMm: 1e-3, minSagittaMm: 1e-4,
                                out _, out double resolvedSweep, out bool isCollinear, out string arcErr))
                            {
                                errorReason = arcErr ?? "degenerate circular arc segment";
                                return false;
                            }
                            if (isCollinear)
                            {
                                rawCurves.Add(new EvaluatedSketchCurve2D
                                {
                                    Kind = "line",
                                    StartU = su,
                                    StartV = sv,
                                    EndU = eu,
                                    EndV = ev,
                                    MidU = 0.5 * (su + eu),
                                    MidV = 0.5 * (sv + ev)
                                });
                                continue;
                            }
                            turnDeg = resolvedSweep;
                        }
                        else
                        {
                            rawCurves.Add(new EvaluatedSketchCurve2D
                            {
                                Kind = "line",
                                StartU = su,
                                StartV = sv,
                                EndU = eu,
                                EndV = ev,
                                MidU = 0.5 * (su + eu),
                                MidV = 0.5 * (sv + ev)
                            });
                            continue;
                        }
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "arc",
                            StartU = su,
                            StartV = sv,
                            EndU = eu,
                            EndV = ev,
                            MidU = mu,
                            MidV = mv,
                            TurnDeg = turnDeg
                        });
                    }
                    else if (ctype == "circle")
                    {
                        object cObj = cd.TryGetValue("center", out var c1) ? c1 : (cd.TryGetValue("centre", out var c2) ? c2 : null);
                        if (!TryEvalPt2(cObj, known, varsMm, out double cu, out double cv) ||
                            !cd.TryGetValue("radius", out var rObj) ||
                            !TryEvalRawExpr(rObj, known, varsMm, out double r) || r <= 0.1)
                        {
                            errorReason = "invalid circle center or radius";
                            return false;
                        }
                        // Revit FamilyCreate.NewBlend requires >= 2 curve segments per loop: split circle into 2 180-deg arcs.
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "arc",
                            StartU = cu + r,
                            StartV = cv,
                            EndU = cu - r,
                            EndV = cv,
                            MidU = cu,
                            MidV = cv + r,
                            TurnDeg = 180.0
                        });
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "arc",
                            StartU = cu - r,
                            StartV = cv,
                            EndU = cu + r,
                            EndV = cv,
                            MidU = cu,
                            MidV = cv - r,
                            TurnDeg = 180.0
                        });
                    }
                    else if (ctype == "elliptical_arc")
                    {
                        object cObj = cd.TryGetValue("center", out var c1) ? c1 : (cd.TryGetValue("centre", out var c2) ? c2 : null);
                        if (!TryEvalPt2(cObj, known, varsMm, out double cu, out double cv) ||
                            !cd.TryGetValue("rx", out var rxObj) || !TryEvalRawExpr(rxObj, known, varsMm, out double rx) || rx <= 0.1 ||
                            !cd.TryGetValue("ry", out var ryObj) || !TryEvalRawExpr(ryObj, known, varsMm, out double ry) || ry <= 0.1)
                        {
                            errorReason = "invalid elliptical_arc center or semi-axes";
                            return false;
                        }
                        double rotDeg = 0.0;
                        if (cd.TryGetValue("rotation_deg", out var rotObj))
                            TryEvalRawExpr(rotObj, known, varsMm, out rotDeg);
                        double sDeg = 0.0, eDeg = 360.0;
                        if (cd.TryGetValue("start_deg", out var sdObj))
                            TryEvalRawExpr(sdObj, known, varsMm, out sDeg);
                        if (cd.TryGetValue("end_deg", out var edObj))
                            TryEvalRawExpr(edObj, known, varsMm, out eDeg);
                        double span = eDeg - sDeg;
                        if (Math.Abs(span) < 1e-4)
                        {
                            errorReason = "degenerate elliptical_arc sweep";
                            return false;
                        }
                        // Split full/near-full 360-deg ellipse into two 180-deg halves (NewBlend requires >= 2 segments).
                        if (Math.Abs(span) >= 359.5)
                        {
                            double midDeg = sDeg + span * 0.5;
                            var p0 = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, sDeg);
                            var pm = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, midDeg);
                            var q1 = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, sDeg + span * 0.25);
                            var q3 = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, sDeg + span * 0.75);
                            rawCurves.Add(new EvaluatedSketchCurve2D
                            {
                                Kind = "elliptical_arc",
                                StartU = p0.U,
                                StartV = p0.V,
                                EndU = pm.U,
                                EndV = pm.V,
                                MidU = q1.U,
                                MidV = q1.V,
                                CenterU = cu,
                                CenterV = cv,
                                RxMm = rx,
                                RyMm = ry,
                                RotationDeg = rotDeg,
                                StartDeg = sDeg,
                                EndDeg = midDeg
                            });
                            rawCurves.Add(new EvaluatedSketchCurve2D
                            {
                                Kind = "elliptical_arc",
                                StartU = pm.U,
                                StartV = pm.V,
                                EndU = p0.U,
                                EndV = p0.V,
                                MidU = q3.U,
                                MidV = q3.V,
                                CenterU = cu,
                                CenterV = cv,
                                RxMm = rx,
                                RyMm = ry,
                                RotationDeg = rotDeg,
                                StartDeg = midDeg,
                                EndDeg = eDeg
                            });
                        }
                        else
                        {
                            var ps = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, sDeg);
                            var pe = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, eDeg);
                            var pm = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, 0.5 * (sDeg + eDeg));
                            rawCurves.Add(new EvaluatedSketchCurve2D
                            {
                                Kind = "elliptical_arc",
                                StartU = ps.U,
                                StartV = ps.V,
                                EndU = pe.U,
                                EndV = pe.V,
                                MidU = pm.U,
                                MidV = pm.V,
                                CenterU = cu,
                                CenterV = cv,
                                RxMm = rx,
                                RyMm = ry,
                                RotationDeg = rotDeg,
                                StartDeg = sDeg,
                                EndDeg = eDeg
                            });
                        }
                    }
                    else
                    {
                        errorReason = $"unsupported blend curve type '{ctype}'";
                        return false;
                    }
                }
            }
            else if (profileObj is IList<object> profList && profList.Count >= 3)
            {
                var pts = EvalLoop2D(profList, known, varsMm);
                if (pts == null || pts.Count < 3)
                {
                    errorReason = "invalid blend polygon profile";
                    return false;
                }
                for (int i = 0; i < pts.Count; i++)
                {
                    var a = pts[i];
                    var b = pts[(i + 1) % pts.Count];
                    if (Math.Sqrt((b.U - a.U) * (b.U - a.U) + (b.V - a.V) * (b.V - a.V)) > 1e-4)
                    {
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "line",
                            StartU = a.U,
                            StartV = a.V,
                            EndU = b.U,
                            EndV = b.V,
                            MidU = 0.5 * (a.U + b.U),
                            MidV = 0.5 * (a.V + b.V)
                        });
                    }
                }
            }
            else
            {
                errorReason = "missing blend contour curves/profile";
                return false;
            }

            if (rawCurves.Count < 2)
            {
                errorReason = "blend contour requires at least 2 curve segments";
                return false;
            }

            // Chain segments end-to-end into one closed loop
            const double snapTol = 0.5;
            var used = new bool[rawCurves.Count];
            used[0] = true;
            var ordered = new List<EvaluatedSketchCurve2D>(rawCurves.Count) { rawCurves[0] };
            double headU = rawCurves[0].StartU, headV = rawCurves[0].StartV;
            double tailU = rawCurves[0].EndU, tailV = rawCurves[0].EndV;

            while (ordered.Count < rawCurves.Count)
            {
                int bestIdx = -1;
                bool bestRev = false;
                double bestDist = double.MaxValue;
                for (int j = 0; j < rawCurves.Count; j++)
                {
                    if (used[j]) continue;
                    var c = rawCurves[j];
                    double dFwd = Math.Sqrt((c.StartU - tailU) * (c.StartU - tailU) + (c.StartV - tailV) * (c.StartV - tailV));
                    if (dFwd <= snapTol && dFwd < bestDist)
                    {
                        bestDist = dFwd;
                        bestIdx = j;
                        bestRev = false;
                    }
                    double dRev = Math.Sqrt((c.EndU - tailU) * (c.EndU - tailU) + (c.EndV - tailV) * (c.EndV - tailV));
                    if (dRev <= snapTol && dRev < bestDist)
                    {
                        bestDist = dRev;
                        bestIdx = j;
                        bestRev = true;
                    }
                }
                if (bestIdx < 0)
                {
                    errorReason = "blend contour segments do not form a single closed loop";
                    return false;
                }
                used[bestIdx] = true;
                var nextSeg = bestRev ? rawCurves[bestIdx].Reversed() : rawCurves[bestIdx];
                tailU = nextSeg.EndU;
                tailV = nextSeg.EndV;
                ordered.Add(nextSeg);
            }

            double closeGap = Math.Sqrt((tailU - headU) * (tailU - headU) + (tailV - headV) * (tailV - headV));
            if (closeGap > snapTol)
            {
                errorReason = $"blend contour loop is open (gap {closeGap:F2} mm)";
                return false;
            }

            // Enforce CCW orientation in sketch plane (u, v)
            var sampled = SampleEvaluatedLoop2D(ordered);
            double area = SignedArea2D(sampled);
            if (Math.Abs(area) < 1e-3)
            {
                errorReason = "degenerate zero-area blend contour";
                return false;
            }
            if (area < 0.0)
            {
                ordered.Reverse();
                for (int i = 0; i < ordered.Count; i++)
                    ordered[i] = ordered[i].Reversed();
            }

            normalizedLoop = ordered;
            return true;
        }

        internal static bool TryEvaluateBlend(
            Dictionary<string, object> fd,
            IReadOnlyDictionary<string, double> varsMm,
            out EvaluatedBlend result,
            out string errorReason)
        {
            result = null;
            errorReason = null;
            if (fd == null)
            {
                errorReason = "null blend form";
                return false;
            }
            if (!fd.TryGetValue("from", out var fromObj) || !fd.TryGetValue("to", out var toObj))
            {
                errorReason = "blend is missing 'from' or 'to' elevation offset";
                return false;
            }
            var known = varsMm != null ? varsMm.Keys.ToList() : new List<string>();
            if (!TryEvalRawExpr(fromObj, known, varsMm, out double fromMm) ||
                !TryEvalRawExpr(toObj, known, varsMm, out double toMm))
            {
                errorReason = "failed evaluating blend 'from'/'to' expressions";
                return false;
            }
            if (Math.Abs(toMm - fromMm) < 0.1)
            {
                errorReason = $"blend top and bottom elevations coincide (from={fromMm:F2}mm, to={toMm:F2}mm)";
                return false;
            }

            string plane = (JsonCodec.GetString(fd, "plane", "xy") ?? "xy").Trim().ToLowerInvariant();
            if (plane != "xy" && plane != "xz" && plane != "yz")
            {
                errorReason = $"unsupported blend sketch plane '{plane}'";
                return false;
            }

            fd.TryGetValue("bottom_curves", out var botCurvesObj);
            fd.TryGetValue("bottom_profile", out var botProfObj);
            fd.TryGetValue("top_curves", out var topCurvesObj);
            fd.TryGetValue("top_profile", out var topProfObj);

            if (!TryParseAndNormalizeBlendLoop(botCurvesObj, botProfObj, known, varsMm, out var botLoop, out string botErr))
            {
                errorReason = "bottom contour: " + botErr;
                return false;
            }
            if (!TryParseAndNormalizeBlendLoop(topCurvesObj, topProfObj, known, varsMm, out var topLoop, out string topErr))
            {
                errorReason = "top contour: " + topErr;
                return false;
            }

            double w0 = fromMm;
            double w1 = toMm;
            if (w0 > w1)
            {
                var tmp = botLoop;
                botLoop = topLoop;
                topLoop = tmp;
                w0 = toMm;
                w1 = fromMm;
            }

            // Align starting segment of topLoop to bottomLoop to prevent twisting in Revit's default vertex map
            if (topLoop.Count > 1)
            {
                int bestShift = 0;
                double bestCost = double.MaxValue;
                if (botLoop.Count == topLoop.Count)
                {
                    int kLen = botLoop.Count;
                    for (int shift = 0; shift < kLen; shift++)
                    {
                        double cost = 0.0;
                        for (int k = 0; k < kLen; k++)
                        {
                            var bc = botLoop[k];
                            var tc = topLoop[(k + shift) % kLen];
                            cost += (bc.StartU - tc.StartU) * (bc.StartU - tc.StartU) +
                                    (bc.StartV - tc.StartV) * (bc.StartV - tc.StartV) +
                                    (bc.MidU - tc.MidU) * (bc.MidU - tc.MidU) +
                                    (bc.MidV - tc.MidV) * (bc.MidV - tc.MidV);
                        }
                        if (cost < bestCost)
                        {
                            bestCost = cost;
                            bestShift = shift;
                        }
                    }
                }
                else
                {
                    var b0 = botLoop[0];
                    for (int shift = 0; shift < topLoop.Count; shift++)
                    {
                        var t0 = topLoop[shift];
                        double d = (b0.StartU - t0.StartU) * (b0.StartU - t0.StartU) +
                                   (b0.StartV - t0.StartV) * (b0.StartV - t0.StartV);
                        if (d < bestCost)
                        {
                            bestCost = d;
                            bestShift = shift;
                        }
                    }
                }
                if (bestShift > 0)
                {
                    var rotated = new List<EvaluatedSketchCurve2D>(topLoop.Count);
                    for (int i = 0; i < topLoop.Count; i++)
                        rotated.Add(topLoop[(i + bestShift) % topLoop.Count]);
                    topLoop = rotated;
                }
            }

            double minX = double.MaxValue, maxX = double.MinValue;
            double minY = double.MaxValue, maxY = double.MinValue;
            double minZ = double.MaxValue, maxZ = double.MinValue;
            void IncludeLoop(List<EvaluatedSketchCurve2D> lp, double w)
            {
                foreach (var pt in SampleEvaluatedLoop2D(lp))
                {
                    var (x, y, z) = MapPlaneUvw(plane, pt.U, pt.V, w);
                    if (x < minX) minX = x;
                    if (x > maxX) maxX = x;
                    if (y < minY) minY = y;
                    if (y > maxY) maxY = y;
                    if (z < minZ) minZ = z;
                    if (z > maxZ) maxZ = z;
                }
            }
            IncludeLoop(botLoop, w0);
            IncludeLoop(topLoop, w1);

            result = new EvaluatedBlend
            {
                Plane = plane,
                BottomCurves = botLoop,
                TopCurves = topLoop,
                BottomMm = w0,
                TopMm = w1,
                MinXMm = minX,
                MaxXMm = maxX,
                MinYMm = minY,
                MaxYMm = maxY,
                MinZMm = minZ,
                MaxZMm = maxZ
            };
            return true;
        }

        internal static bool TryEvaluateRevolveBoundsMm(
            Dictionary<string, object> fd,
            IReadOnlyDictionary<string, double> varsMm,
            out double minXMm, out double maxXMm,
            out double minYMm, out double maxYMm,
            out double minZMm, out double maxZMm)
        {
            minXMm = maxXMm = minYMm = maxYMm = minZMm = maxZMm = 0.0;
            if (fd == null)
                return false;

            var known = varsMm != null ? varsMm.Keys.ToList() : new List<string>();
            if (fd.TryGetValue("profile", out var profObj) && profObj is IList<object> profList && profList.Count >= 2)
            {
                var pts = new List<(double U, double V)>(profList.Count);
                foreach (var item in profList)
                {
                    if (!(item is IList<object> pair) || pair.Count < 2)
                        return false;
                    if (!TryEvalRawExpr(pair[0], known, varsMm, out double u) ||
                        !TryEvalRawExpr(pair[1], known, varsMm, out double v))
                        return false;
                    pts.Add((u, v));
                }

                string plane = (JsonCodec.GetString(fd, "plane", "xz") ?? "xz").Trim().ToLowerInvariant();
                double axisU = fd.TryGetValue("axis_u", out var auObj) && TryEvalRawExpr(auObj, known, varsMm, out double au) ? au : 0.0;
                double defaultAxisX = plane == "yz" ? 0.0 : axisU;
                double defaultAxisY = plane == "yz" ? axisU : 0.0;
                double axisX = fd.TryGetValue("axis_x", out var axObj) && TryEvalRawExpr(axObj, known, varsMm, out double ax) ? ax : defaultAxisX;
                double axisY = fd.TryGetValue("axis_y", out var ayObj) && TryEvalRawExpr(ayObj, known, varsMm, out double ay) ? ay : defaultAxisY;
                double axisZ = fd.TryGetValue("axis_z", out var azObj) && TryEvalRawExpr(azObj, known, varsMm, out double az) ? az : 0.0;
                double startDeg = fd.TryGetValue("start_deg", out var sdObj) && TryEvalRawExpr(sdObj, known, varsMm, out double sd) ? sd : 0.0;
                double endDeg = fd.TryGetValue("end_deg", out var edObj) && TryEvalRawExpr(edObj, known, varsMm, out double ed) ? ed : 360.0;

                double maxR = 0.0;
                double minV = double.MaxValue, maxV = double.MinValue;
                foreach (var (u, v) in pts)
                {
                    double r = Math.Abs(u - axisU);
                    if (r > maxR) maxR = r;
                    if (v < minV) minV = v;
                    if (v > maxV) maxV = v;
                }
                if (minV > maxV)
                    return false;

                double sweepDeg = Math.Abs(endDeg - startDeg);
                if (sweepDeg <= 1e-6)
                    return false;
                double radMinCos = -1.0, radMaxCos = 1.0, radMinSin = -1.0, radMaxSin = 1.0;
                if (sweepDeg > 1e-6 && sweepDeg < 360.0 - 1e-6)
                {
                    double a0 = Math.Min(startDeg, endDeg);
                    double a1 = Math.Max(startDeg, endDeg);
                    radMinCos = double.MaxValue; radMaxCos = double.MinValue;
                    radMinSin = double.MaxValue; radMaxSin = double.MinValue;
                    var sampleAngles = new List<double> { a0, a1 };
                    double firstQuarter = Math.Ceiling(a0 / 90.0) * 90.0;
                    for (double q = firstQuarter; q < a1; q += 90.0)
                        sampleAngles.Add(q);
                    foreach (double deg in sampleAngles)
                    {
                        double rad = deg * Math.PI / 180.0;
                        double c = Math.Cos(rad), s = Math.Sin(rad);
                        if (c < radMinCos) radMinCos = c;
                        if (c > radMaxCos) radMaxCos = c;
                        if (s < radMinSin) radMinSin = s;
                        if (s > radMaxSin) radMaxSin = s;
                    }
                    // Include radial points down to minR (0 if profile touches axis)
                    double minR = pts.Min(p => Math.Abs(p.U - axisU));
                    double c0 = Math.Min(minR * radMinCos, maxR * radMinCos);
                    double c1 = Math.Max(minR * radMaxCos, maxR * radMaxCos);
                    double s0 = Math.Min(minR * radMinSin, maxR * radMinSin);
                    double s1 = Math.Max(minR * radMaxSin, maxR * radMaxSin);
                    if (plane == "xy")
                    {
                        minXMm = axisX + c0; maxXMm = axisX + c1;
                        minYMm = minV; maxYMm = maxV;
                        minZMm = axisZ + s0; maxZMm = axisZ + s1;
                    }
                    else
                    {
                        minXMm = axisX + c0; maxXMm = axisX + c1;
                        minYMm = axisY + s0; maxYMm = axisY + s1;
                        minZMm = minV; maxZMm = maxV;
                    }
                    return true;
                }

                if (plane == "xy")
                {
                    minXMm = axisX - maxR; maxXMm = axisX + maxR;
                    minYMm = minV; maxYMm = maxV;
                    minZMm = axisZ - maxR; maxZMm = axisZ + maxR;
                }
                else
                {
                    minXMm = axisX - maxR; maxXMm = axisX + maxR;
                    minYMm = axisY - maxR; maxYMm = axisY + maxR;
                    minZMm = minV; maxZMm = maxV;
                }
                return true;
            }

            return TryEvaluateExplicitBoundsMm(fd, known, varsMm, out minXMm, out maxXMm, out minYMm, out maxYMm, out minZMm, out maxZMm);
        }

        internal static bool TryEvaluateSweepBoundsMm(
            Dictionary<string, object> fd,
            IReadOnlyDictionary<string, double> varsMm,
            out double minXMm, out double maxXMm,
            out double minYMm, out double maxYMm,
            out double minZMm, out double maxZMm)
        {
            minXMm = maxXMm = minYMm = maxYMm = minZMm = maxZMm = 0.0;
            if (fd == null)
                return false;

            // Swept-blend shorthand with bottom/top profiles + from/to behaves like blend bounds
            if (!fd.ContainsKey("path") &&
                (fd.ContainsKey("bottom_curves") || fd.ContainsKey("bottom_profile")) &&
                (fd.ContainsKey("top_curves") || fd.ContainsKey("top_profile")) &&
                TryEvaluateBlend(fd, varsMm, out var eb, out _))
            {
                minXMm = eb.MinXMm; maxXMm = eb.MaxXMm;
                minYMm = eb.MinYMm; maxYMm = eb.MaxYMm;
                minZMm = eb.MinZMm; maxZMm = eb.MaxZMm;
                return true;
            }

            var known = varsMm != null ? varsMm.Keys.ToList() : new List<string>();
            if (fd.TryGetValue("path", out var pathObj) && pathObj is IList<object> pathList && pathList.Count >= 2)
            {
                double pMinX = double.MaxValue, pMaxX = double.MinValue;
                double pMinY = double.MaxValue, pMaxY = double.MinValue;
                double pMinZ = double.MaxValue, pMaxZ = double.MinValue;
                foreach (var item in pathList)
                {
                    if (!(item is IList<object> pt) || pt.Count < 3)
                        return false;
                    if (!TryEvalRawExpr(pt[0], known, varsMm, out double x) ||
                        !TryEvalRawExpr(pt[1], known, varsMm, out double y) ||
                        !TryEvalRawExpr(pt[2], known, varsMm, out double z))
                        return false;
                    if (x < pMinX) pMinX = x; if (x > pMaxX) pMaxX = x;
                    if (y < pMinY) pMinY = y; if (y > pMaxY) pMaxY = y;
                    if (z < pMinZ) pMinZ = z; if (z > pMaxZ) pMaxZ = z;
                }

                double minU = 0.0, maxU = 0.0, minV = 0.0, maxV = 0.0, maxRadius = 0.0;
                bool hasProfile = false;
                void AccumulateProfile(string key)
                {
                    if (!fd.TryGetValue(key, out var po) || !(po is IList<object> pl))
                        return;
                    foreach (var pItem in pl)
                    {
                        if (!(pItem is IList<object> pair) || pair.Count < 2)
                            continue;
                        if (!TryEvalRawExpr(pair[0], known, varsMm, out double u) ||
                            !TryEvalRawExpr(pair[1], known, varsMm, out double v))
                            continue;
                        if (!hasProfile)
                        {
                            minU = maxU = u;
                            minV = maxV = v;
                            hasProfile = true;
                        }
                        else
                        {
                            if (u < minU) minU = u; if (u > maxU) maxU = u;
                            if (v < minV) minV = v; if (v > maxV) maxV = v;
                        }
                        double r = Math.Sqrt(u * u + v * v);
                        if (r > maxRadius) maxRadius = r;
                    }
                }
                AccumulateProfile("profile");
                AccumulateProfile("bottom_profile");
                AccumulateProfile("top_profile");
                AccumulateProfile("profile1");
                AccumulateProfile("profile2");

                if (!hasProfile && fd.TryGetValue("radius", out var rObj) && TryEvalRawExpr(rObj, known, varsMm, out double rad) && rad > 0.0)
                {
                    minU = -rad; maxU = rad;
                    minV = -rad; maxV = rad;
                    maxRadius = rad;
                    hasProfile = true;
                }

                double maxAbsU = Math.Max(Math.Abs(minU), Math.Abs(maxU));
                double dx = pMaxX - pMinX;
                double dy = pMaxY - pMinY;
                double dz = pMaxZ - pMinZ;

                if (dy < 1e-6 && dz < 1e-6)
                {
                    minXMm = pMinX; maxXMm = pMaxX;
                    minYMm = pMinY + minU; maxYMm = pMaxY + maxU;
                    minZMm = pMinZ + minV; maxZMm = pMaxZ + maxV;
                }
                else if (dx < 1e-6 && dz < 1e-6)
                {
                    minXMm = pMinX + minU; maxXMm = pMaxX + maxU;
                    minYMm = pMinY; maxYMm = pMaxY;
                    minZMm = pMinZ + minV; maxZMm = pMaxZ + maxV;
                }
                else if (dx < 1e-6 && dy < 1e-6)
                {
                    minXMm = pMinX + minU; maxXMm = pMaxX + maxU;
                    minYMm = pMinY + minV; maxYMm = pMaxY + maxV;
                    minZMm = pMinZ; maxZMm = pMaxZ;
                }
                else if (dz < 1e-6)
                {
                    minXMm = pMinX - maxAbsU; maxXMm = pMaxX + maxAbsU;
                    minYMm = pMinY - maxAbsU; maxYMm = pMaxY + maxAbsU;
                    minZMm = pMinZ + minV; maxZMm = pMaxZ + maxV;
                }
                else if (dy < 1e-6)
                {
                    minXMm = pMinX - maxAbsU; maxXMm = pMaxX + maxAbsU;
                    minYMm = pMinY + minV; maxYMm = pMaxY + maxV;
                    minZMm = pMinZ - maxAbsU; maxZMm = pMaxZ + maxAbsU;
                }
                else if (dx < 1e-6)
                {
                    minXMm = pMinX + minV; maxXMm = pMaxX + maxV;
                    minYMm = pMinY - maxAbsU; maxYMm = pMaxY + maxAbsU;
                    minZMm = pMinZ - maxAbsU; maxZMm = pMaxZ + maxAbsU;
                }
                else
                {
                    minXMm = pMinX - maxRadius; maxXMm = pMaxX + maxRadius;
                    minYMm = pMinY - maxRadius; maxYMm = pMaxY + maxRadius;
                    minZMm = pMinZ - maxRadius; maxZMm = pMaxZ + maxRadius;
                }
                return true;
            }

            return TryEvaluateExplicitBoundsMm(fd, known, varsMm, out minXMm, out maxXMm, out minYMm, out maxYMm, out minZMm, out maxZMm);
        }

        private static bool TryEvaluateExplicitBoundsMm(
            Dictionary<string, object> fd,
            IEnumerable<string> known,
            IReadOnlyDictionary<string, double> varsMm,
            out double minXMm, out double maxXMm,
            out double minYMm, out double maxYMm,
            out double minZMm, out double maxZMm)
        {
            minXMm = maxXMm = minYMm = maxYMm = minZMm = maxZMm = 0.0;
            if (fd == null ||
                !fd.TryGetValue("x0", out var x0o) || !fd.TryGetValue("x1", out var x1o) ||
                !fd.TryGetValue("y0", out var y0o) || !fd.TryGetValue("y1", out var y1o) ||
                !fd.TryGetValue("z0", out var z0o) || !fd.TryGetValue("z1", out var z1o))
                return false;

            if (!TryEvalRawExpr(x0o, known, varsMm, out double x0) ||
                !TryEvalRawExpr(x1o, known, varsMm, out double x1) ||
                !TryEvalRawExpr(y0o, known, varsMm, out double y0) ||
                !TryEvalRawExpr(y1o, known, varsMm, out double y1) ||
                !TryEvalRawExpr(z0o, known, varsMm, out double z0) ||
                !TryEvalRawExpr(z1o, known, varsMm, out double z1))
                return false;

            minXMm = Math.Min(x0, x1); maxXMm = Math.Max(x0, x1);
            minYMm = Math.Min(y0, y1); maxYMm = Math.Max(y0, y1);
            minZMm = Math.Min(z0, z1); maxZMm = Math.Max(z0, z1);
            return true;
        }

        internal const double DefaultDotSymbolRadiusMm = 15.0;
        internal const double MmToFeet = 1.0 / 304.8;
        internal const double MetersToFeet = 1.0 / 0.3048;

        internal static double ResolveSymbolUnitToFeet(bool isParametricSymbol, string docUnits)
        {
            if (isParametricSymbol)
                return MmToFeet;
            string u = (docUnits ?? "mm").Trim().ToLowerInvariant();
            return u == "m" ? MetersToFeet : MmToFeet;
        }

        internal static bool TryPlanSymbolicCurves2DFeet(
            Dictionary<string, object> sym,
            bool isParametricSymbol,
            string docUnits,
            IEnumerable<string> knownNames,
            IReadOnlyDictionary<string, double> varsMm,
            double shortCurveTolFt,
            out List<PlannedSymbolicCurve2D> curvesFt,
            out string errorReason)
        {
            curvesFt = new List<PlannedSymbolicCurve2D>();
            double toFeet = ResolveSymbolUnitToFeet(isParametricSymbol, docUnits);
            double defaultDotRadiusInUnits = (DefaultDotSymbolRadiusMm * MmToFeet) / toFeet;
            double minRadiusInUnits = Math.Max(shortCurveTolFt / toFeet, 1e-6);

            bool passFormulaVars = isParametricSymbol || Math.Abs(toFeet - MmToFeet) < 1e-9;
            if (!TryPlanSymbolicCurves2D(
                    sym,
                    passFormulaVars ? knownNames : null,
                    passFormulaVars ? varsMm : null,
                    out var rawCurves,
                    out errorReason,
                    defaultDotRadius: defaultDotRadiusInUnits,
                    minRadius: minRadiusInUnits))
            {
                return false;
            }

            foreach (var c in rawCurves)
            {
                curvesFt.Add(new PlannedSymbolicCurve2D
                {
                    Kind = c.Kind,
                    StartX = c.StartX * toFeet,
                    StartY = c.StartY * toFeet,
                    EndX = c.EndX * toFeet,
                    EndY = c.EndY * toFeet,
                    MidX = c.MidX * toFeet,
                    MidY = c.MidY * toFeet
                });
            }
            return curvesFt.Count > 0;
        }

        internal sealed class PlannedSymbolicCurve2D
        {
            public string Kind { get; set; } // "line" or "arc"
            public double StartX { get; set; }
            public double StartY { get; set; }
            public double EndX { get; set; }
            public double EndY { get; set; }
            public double MidX { get; set; }
            public double MidY { get; set; }
        }

        internal sealed class PlannedSymbolVisibility
        {
            public bool HasVisibilityControl { get; set; }
            public bool IsStaticallyHidden { get; set; }
            public string DirectParameterName { get; set; }
            public string FormulaExpression { get; set; }
        }

        internal static List<PlannedSymbolicCurve2D> SplitCircleToHalfArcsMm(double cx, double cy, double radius)
        {
            // Revit FamilyCreate.NewSymbolicCurve requires bounded curves; full 2*pi arcs are split into two 180-deg arcs.
            return new List<PlannedSymbolicCurve2D>(2)
            {
                new PlannedSymbolicCurve2D
                {
                    Kind = "arc",
                    StartX = cx + radius,
                    StartY = cy,
                    MidX = cx,
                    MidY = cy + radius,
                    EndX = cx - radius,
                    EndY = cy
                },
                new PlannedSymbolicCurve2D
                {
                    Kind = "arc",
                    StartX = cx - radius,
                    StartY = cy,
                    MidX = cx,
                    MidY = cy - radius,
                    EndX = cx + radius,
                    EndY = cy
                }
            };
        }

        private static bool TryEvalSymbolPoint2D(
            Dictionary<string, object> sym,
            string[] xKeys,
            string[] yKeys,
            string[] arrKeys,
            IEnumerable<string> knownNames,
            IReadOnlyDictionary<string, double> vars,
            out double x,
            out double y)
        {
            x = 0.0;
            y = 0.0;
            if (sym == null) return false;
            int pairCount = Math.Min(xKeys.Length, yKeys.Length);
            for (int i = 0; i < pairCount; i++)
            {
                if (sym.TryGetValue(xKeys[i], out var xo) && sym.TryGetValue(yKeys[i], out var yo) &&
                    TryEvalRawExpr(xo, knownNames, vars, out x) &&
                    TryEvalRawExpr(yo, knownNames, vars, out y))
                {
                    return true;
                }
            }
            foreach (var ak in arrKeys)
            {
                if (sym.TryGetValue(ak, out var ao) && TryEvalPt2(ao, knownNames, vars, out x, out y))
                    return true;
            }
            return false;
        }

        internal static bool TryPlanSymbolicCurves2D(
            Dictionary<string, object> sym,
            IEnumerable<string> knownNames,
            IReadOnlyDictionary<string, double> vars,
            out List<PlannedSymbolicCurve2D> curves,
            out string errorReason,
            double defaultDotRadius = DefaultDotSymbolRadiusMm,
            double minRadius = 0.5)
        {
            curves = new List<PlannedSymbolicCurve2D>();
            errorReason = null;
            if (sym == null)
            {
                errorReason = "null symbol entry";
                return false;
            }

            string kind = (JsonCodec.GetString(sym, "type", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            if (kind == "line")
            {
                double x0, y0, x1, y1;
                bool ok = false;
                if (sym.TryGetValue("x0", out var x0o) && sym.TryGetValue("y0", out var y0o) &&
                    sym.TryGetValue("x1", out var x1o) && sym.TryGetValue("y1", out var y1o) &&
                    TryEvalRawExpr(x0o, knownNames, vars, out x0) &&
                    TryEvalRawExpr(y0o, knownNames, vars, out y0) &&
                    TryEvalRawExpr(x1o, knownNames, vars, out x1) &&
                    TryEvalRawExpr(y1o, knownNames, vars, out y1))
                {
                    ok = true;
                }
                else if (sym.TryGetValue("start", out var sObj) && sym.TryGetValue("end", out var eObj) &&
                         TryEvalPt2(sObj, knownNames, vars, out x0, out y0) &&
                         TryEvalPt2(eObj, knownNames, vars, out x1, out y1))
                {
                    ok = true;
                }
                else
                {
                    x0 = y0 = x1 = y1 = 0.0;
                }

                if (!ok)
                {
                    errorReason = "missing or invalid line endpoints";
                    return false;
                }
                double dx = x1 - x0;
                double dy = y1 - y0;
                if (Math.Sqrt(dx * dx + dy * dy) <= Math.Min(minRadius, 1e-4))
                {
                    errorReason = "degenerate zero-length line";
                    return false;
                }
                curves.Add(new PlannedSymbolicCurve2D
                {
                    Kind = "line",
                    StartX = x0,
                    StartY = y0,
                    EndX = x1,
                    EndY = y1,
                    MidX = 0.5 * (x0 + x1),
                    MidY = 0.5 * (y0 + y1)
                });
                return true;
            }

            if (kind == "arc")
            {
                if (!TryEvalSymbolPoint2D(sym, new[] { "cx", "x" }, new[] { "cy", "y" }, new[] { "center", "centre" }, knownNames, vars, out double cx, out double cy))
                {
                    errorReason = "missing or invalid arc center";
                    return false;
                }
                if (!sym.TryGetValue("radius", out var rObj) || !TryEvalRawExpr(rObj, knownNames, vars, out double r) || r <= minRadius)
                {
                    errorReason = "missing or degenerate arc radius";
                    return false;
                }
                double a0Deg = 0.0;
                if (sym.TryGetValue("start_deg", out var sDegObj) && sDegObj != null)
                {
                    if (!TryEvalRawExpr(sDegObj, knownNames, vars, out a0Deg))
                    {
                        errorReason = "invalid arc start_deg";
                        return false;
                    }
                }
                double a1Deg = 90.0;
                if (sym.TryGetValue("end_deg", out var eDegObj) && eDegObj != null)
                {
                    if (!TryEvalRawExpr(eDegObj, knownNames, vars, out a1Deg))
                    {
                        errorReason = "invalid arc end_deg";
                        return false;
                    }
                }
                double spanDeg = a1Deg - a0Deg;
                if (Math.Abs(spanDeg) <= 1e-3)
                {
                    errorReason = "degenerate zero-sweep arc";
                    return false;
                }
                if (Math.Abs(spanDeg) >= 359.5)
                {
                    curves.AddRange(SplitCircleToHalfArcsMm(cx, cy, r));
                    return true;
                }

                double a0Rad = a0Deg * Math.PI / 180.0;
                double a1Rad = a1Deg * Math.PI / 180.0;
                double midRad = 0.5 * (a0Rad + a1Rad);
                curves.Add(new PlannedSymbolicCurve2D
                {
                    Kind = "arc",
                    StartX = cx + r * Math.Cos(a0Rad),
                    StartY = cy + r * Math.Sin(a0Rad),
                    MidX = cx + r * Math.Cos(midRad),
                    MidY = cy + r * Math.Sin(midRad),
                    EndX = cx + r * Math.Cos(a1Rad),
                    EndY = cy + r * Math.Sin(a1Rad)
                });
                return true;
            }

            if (kind == "circle")
            {
                if (!TryEvalSymbolPoint2D(sym, new[] { "cx", "x" }, new[] { "cy", "y" }, new[] { "center", "centre" }, knownNames, vars, out double cx, out double cy))
                {
                    errorReason = "missing or invalid circle center";
                    return false;
                }
                if (!sym.TryGetValue("radius", out var rObj) || !TryEvalRawExpr(rObj, knownNames, vars, out double r) || r <= minRadius)
                {
                    errorReason = "missing or degenerate circle radius";
                    return false;
                }
                curves.AddRange(SplitCircleToHalfArcsMm(cx, cy, r));
                return true;
            }

            if (kind == "dot")
            {
                if (!TryEvalSymbolPoint2D(sym, new[] { "cx", "x" }, new[] { "cy", "y" }, new[] { "center", "centre", "at", "point" }, knownNames, vars, out double cx, out double cy))
                {
                    errorReason = "missing or invalid dot center";
                    return false;
                }
                double r = defaultDotRadius;
                if (sym.TryGetValue("radius", out var rObj) && rObj != null)
                {
                    if (!TryEvalRawExpr(rObj, knownNames, vars, out r))
                    {
                        errorReason = "invalid dot radius";
                        return false;
                    }
                }
                if (r <= Math.Min(minRadius, 0.1))
                {
                    errorReason = "degenerate dot radius";
                    return false;
                }
                curves.AddRange(SplitCircleToHalfArcsMm(cx, cy, r));
                return true;
            }

            errorReason = $"unsupported symbol type '{kind}'";
            return false;
        }

        internal static PlannedSymbolVisibility PlanSymbolVisibility(
            Dictionary<string, object> sym,
            IEnumerable<string> knownYesNoParamNames = null)
        {
            var result = new PlannedSymbolVisibility();
            if (sym == null) return result;

            object visObj = null;
            if (!sym.TryGetValue("visible", out visObj) || visObj == null)
            {
                if (!sym.TryGetValue("visible_param", out visObj) || visObj == null)
                    return result;
            }

            if (visObj is bool b)
            {
                if (!b)
                {
                    result.HasVisibilityControl = true;
                    result.IsStaticallyHidden = true;
                }
                return result;
            }

            if (visObj is string s)
            {
                string trimmed = s.Trim();
                if (string.IsNullOrEmpty(trimmed) || trimmed.Equals("true", StringComparison.OrdinalIgnoreCase))
                    return result;
                if (trimmed.Equals("false", StringComparison.OrdinalIgnoreCase))
                {
                    result.HasVisibilityControl = true;
                    result.IsStaticallyHidden = true;
                    return result;
                }

                result.HasVisibilityControl = true;
                bool hasOperators = trimmed.IndexOfAny(new[] { '<', '>', '=', '!', '+', '-', '*', '/', '(', ')', ',' }) >= 0;
                if (!hasOperators)
                {
                    string canonical = trimmed;
                    if (knownYesNoParamNames != null)
                    {
                        foreach (var kp in knownYesNoParamNames)
                        {
                            if (!string.IsNullOrWhiteSpace(kp) && string.Equals(kp.Trim(), trimmed, StringComparison.OrdinalIgnoreCase))
                            {
                                canonical = kp.Trim();
                                break;
                            }
                        }
                    }
                    result.DirectParameterName = canonical;
                    result.FormulaExpression = canonical;
                }
                else
                {
                    result.FormulaExpression = trimmed;
                }
                return result;
            }

            try
            {
                double num = Convert.ToDouble(visObj, CultureInfo.InvariantCulture);
                if (Math.Abs(num) <= 1e-9)
                {
                    result.HasVisibilityControl = true;
                    result.IsStaticallyHidden = true;
                }
            }
            catch
            {
                // Non-numeric / non-string / non-bool visibility values default to visible.
            }
            return result;
        }
    }

    internal static partial class BimBuilder
    {
        private const double Tier2AnchorOffsetMm = 5000.0;
        private const double Tier2MmToFt = 1.0 / 304.8;
        private const double Tier2FtToMm = 304.8;

        /// <summary>
        /// Compiles a Tier-2 native parametric .rfa family from `def["parametric"]`:
        /// - Geometric (locale-independent) template datum discovery &amp; trim cleanup
        /// - Deduplicated star-topology ReferencePlanes anchored at -5000 mm (never flips sign or chains)
        /// - Native Extrusions + Void cuts + Z parameter associations + Material &amp; Subcategory binding
        /// - Conditional Yes/No visibility formulas + ARC-66 cut-plane visibility rules
        /// - Flexing 2D SymbolicCurves aligned to lowered ReferencePlanes
        /// - Per-form SubTransaction fallback to FreeFormElement if any single form fails
        /// - Strict multi-type + wall-thickness (120/250/400 mm) Flex Gate before saving to rfa-cache
        /// Returns saved cachePath on PASS, or null (with structured failure reason) to trigger Tier-3 fallback.
        /// </summary>
        private static string CompileTier2FamilyRfa(
            BimBuildContext b,
            Dictionary<string, object> def,
            string famName,
            string category,
            string hosting,
            string cachePath,
            out Dictionary<string, object> report,
            Dictionary<string, string> compiledRfaPathsByKey = null)
        {
            report = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["attempted"] = true,
                ["passed"] = false
            };

            var paramSpec = JsonCodec.GetObject(def, "parametric");
            var formDefs = new List<Dictionary<string, object>>();
            if (paramSpec != null && paramSpec.TryGetValue("forms", out var fObj) && fObj is IList<object> fList)
                formDefs.AddRange(fList.OfType<Dictionary<string, object>>());

            bool hasNested = HasNestedInstances(def);
            bool hasConnectors = HasFamilyConnectors(def);
            if (formDefs.Count == 0 && !hasNested && !hasConnectors)
            {
                report["reason"] = "no_parametric_forms";
                return null;
            }

            string key = JsonCodec.GetString(def, "key", famName) ?? famName;
            // A curtain wall door/window fills a grid cell: no host wall, no opening, and the cell gives its size.
            bool isCurtainPanel = hosting.Equals("curtain_panel", StringComparison.OrdinalIgnoreCase);
            bool isWallOpening = !isCurtainPanel && (
                hosting.Equals("wall_opening", StringComparison.OrdinalIgnoreCase) ||
                category.Equals("OST_Doors", StringComparison.OrdinalIgnoreCase) ||
                category.Equals("OST_Windows", StringComparison.OrdinalIgnoreCase));
            bool isFaceHosted =
                hosting.Equals("face", StringComparison.OrdinalIgnoreCase) ||
                hosting.Equals("face_based", StringComparison.OrdinalIgnoreCase);
            // A window's Z counts from its sill, except in a curtain wall cell, where the cell starts at the bottom edge.
            bool isCurtainWindow = isCurtainPanel && category.Equals("OST_Windows", StringComparison.OrdinalIgnoreCase);
            bool isWindow = !isCurtainWindow && category.Equals("OST_Windows", StringComparison.OrdinalIgnoreCase);
            bool isDoor = category.Equals("OST_Doors", StringComparison.OrdinalIgnoreCase);

            // Doors/Windows & Face-Based families require dedicated .rft templates;
            // level/work-plane categories use clean Generic Model.rft + OwnerFamily.FamilyCategory.
            string rftPath = (isWallOpening || isFaceHosted || isCurtainPanel)
                ? ResolveFamilyTemplatePathForDef(b, def, category, hosting)
                : ResolveFamilyTemplatePath(JsonCodec.GetString(def, "template_path", string.Empty), b.Doc);
            if (string.IsNullOrEmpty(rftPath) || !File.Exists(rftPath))
                rftPath = ResolveFamilyTemplatePathForDef(b, def, category, hosting);
            if (string.IsNullOrEmpty(rftPath) || !File.Exists(rftPath))
            {
                report["reason"] = "missing_rft_template";
                return null;
            }

            string cacheDir = Path.GetDirectoryName(cachePath);
            if (!string.IsNullOrEmpty(cacheDir))
                Directory.CreateDirectory(cacheDir);

            // Scan SharedParameterElements in host document once to preserve exact studio/AGR GUIDs
            var docSharedNames = new Dictionary<string, Guid>(StringComparer.OrdinalIgnoreCase);
            foreach (SharedParameterElement spe in new FilteredElementCollector(b.Doc).OfClass(typeof(SharedParameterElement)))
            {
                try
                {
                    var guid = spe.GuidValue;
                    var pName = spe.GetDefinition()?.Name;
                    if (guid != Guid.Empty && !string.IsNullOrWhiteSpace(pName) && !docSharedNames.ContainsKey(pName))
                        docSharedNames[pName] = guid;
                }
                catch { }
            }

            double flexTolMm = paramSpec != null ? GetDouble(paramSpec, "flex_tolerance_mm", 5.0) : 5.0;
            if (flexTolMm < 1.0) flexTolMm = 5.0;

            var famDoc = OpenFreshFamilyDocument(b.Doc.Application, rftPath, out string tempRftCopy);
            bool didSaveAs = false;
            try
            {
                var famMgr = famDoc.FamilyManager;

                // Discover views, level, dummy host wall, and core planes purely geometrically (zero localized strings)
                var planView = new FilteredElementCollector(famDoc)
                    .OfClass(typeof(View))
                    .Cast<View>()
                    .FirstOrDefault(v => !v.IsTemplate && v.ViewType == ViewType.FloorPlan);
                var refLevel = new FilteredElementCollector(famDoc)
                    .OfClass(typeof(Level))
                    .Cast<Level>()
                    .OrderBy(l => Math.Abs(l.Elevation))
                    .FirstOrDefault();
                if (planView == null || refLevel == null)
                {
                    report["reason"] = "template_missing_plan_or_level";
                    return null;
                }

                var dummyWall = new FilteredElementCollector(famDoc).OfClass(typeof(Wall)).Cast<Wall>().FirstOrDefault();
                var templateFormIds = new HashSet<long>(
                    new FilteredElementCollector(famDoc).OfClass(typeof(GenericForm)).Select(e => e.Id.Value));
                double dummyWallWidthMm = dummyWall != null ? dummyWall.Width * Tier2FtToMm : 200.0;
                double halfWallFt = dummyWall != null ? dummyWall.Width * 0.5 : 100.0 * Tier2MmToFt;

                var allTemplatePlanes = new FilteredElementCollector(famDoc)
                    .OfClass(typeof(ReferencePlane))
                    .Cast<ReferencePlane>()
                    .ToList();

                ReferencePlane FindTemplatePlane(Func<ReferencePlane, bool> pred)
                {
                    foreach (var rp in allTemplatePlanes)
                    {
                        try { if (pred(rp)) return rp; } catch { }
                    }
                    return null;
                }

                var rpCenterLR = FindTemplatePlane(rp => Math.Abs(rp.GetPlane().Normal.X) > 0.99 && Math.Abs(rp.GetPlane().Origin.X) < 1e-4);
                var rpCenterFB = FindTemplatePlane(rp => Math.Abs(rp.GetPlane().Normal.Y) > 0.99 && Math.Abs(rp.GetPlane().Origin.Y) < 1e-4);
                // Left/right planes of the curtain templates are driven by the cell, not by a family parameter.
                var rpLeft     = isCurtainPanel ? null : FindTemplatePlane(rp => Math.Abs(rp.GetPlane().Normal.X) > 0.99 && rp.GetPlane().Origin.X < -0.1);
                var rpRight    = isCurtainPanel ? null : FindTemplatePlane(rp => Math.Abs(rp.GetPlane().Normal.X) > 0.99 && rp.GetPlane().Origin.X > 0.1);
                var rpExtWall  = dummyWall != null
                    ? FindTemplatePlane(rp => Math.Abs(rp.GetPlane().Normal.Y) > 0.99 && Math.Abs(rp.GetPlane().Origin.Y - halfWallFt) < 5.0 * Tier2MmToFt)
                    : null;
                var rpIntWall  = dummyWall != null
                    ? FindTemplatePlane(rp => Math.Abs(rp.GetPlane().Normal.Y) > 0.99 && Math.Abs(rp.GetPlane().Origin.Y + halfWallFt) < 5.0 * Tier2MmToFt)
                    : null;
                var rpSill = isWindow
                    ? FindTemplatePlane(rp => Math.Abs(rp.GetPlane().Normal.Z) > 0.99 && rp.GetPlane().Origin.Z > 100.0 * Tier2MmToFt && rp.GetPlane().Origin.Z < 1500.0 * Tier2MmToFt)
                    : null;

                if (rpCenterLR == null || rpCenterFB == null)
                {
                    report["reason"] = "template_missing_center_planes";
                    return null;
                }

                // Discover built-in Width / Height / Window Default Sill Height parameters (locale-independent!)
                FamilyParameter pBuiltInWidth = isWallOpening
                    ? (famMgr.get_Parameter(BuiltInParameter.DOOR_WIDTH) ?? famMgr.get_Parameter(BuiltInParameter.FAMILY_WIDTH_PARAM))
                    : null;
                FamilyParameter pBuiltInHeight = isWallOpening
                    ? (famMgr.get_Parameter(BuiltInParameter.DOOR_HEIGHT) ?? famMgr.get_Parameter(BuiltInParameter.FAMILY_HEIGHT_PARAM) ?? famMgr.get_Parameter(BuiltInParameter.FURNITURE_HEIGHT))
                    : null;

                FamilyParameter pBuiltInSill = null;
                if (isWindow)
                {
                    // Match the Dimension labeling rpSill (e.g. "Default Sill Height" / "Высота подоконника по умолчанию")
                    if (rpSill != null)
                    {
                        foreach (Dimension dim in new FilteredElementCollector(famDoc).OfClass(typeof(Dimension)).Cast<Dimension>())
                        {
                            try
                            {
                                if (dim.FamilyLabel != null && dim.Value.HasValue &&
                                    Math.Abs(dim.Value.Value - rpSill.GetPlane().Origin.Z) < 5.0 * Tier2MmToFt)
                                {
                                    pBuiltInSill = dim.FamilyLabel;
                                    break;
                                }
                            }
                            catch { }
                        }
                    }
                    if (pBuiltInSill == null)
                    {
                        foreach (FamilyParameter fp in famMgr.Parameters)
                        {
                            string n = fp?.Definition?.Name ?? string.Empty;
                            if (fp.StorageType == StorageType.Double &&
                                (n.IndexOf("Sill", StringComparison.OrdinalIgnoreCase) >= 0 ||
                                 n.IndexOf("подоконник", StringComparison.OrdinalIgnoreCase) >= 0))
                            {
                                pBuiltInSill = fp;
                                break;
                            }
                        }
                    }
                }

                // Parse IR parameter definitions & default numeric variables (mm)
                var paramDefs = new List<Dictionary<string, object>>();
                if (def.TryGetValue("parameters", out var pObj) && pObj is IList<object> pList)
                    paramDefs.AddRange(pList.OfType<Dictionary<string, object>>());

                var defaultVarsMm = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase)
                {
                    ["Wall Thickness"] = dummyWallWidthMm
                };
                var paramIsLength = new Dictionary<string, bool>(StringComparer.OrdinalIgnoreCase)
                {
                    ["Wall Thickness"] = true
                };
                foreach (var pd in paramDefs)
                {
                    string pn = JsonCodec.GetString(pd, "name")?.Trim();
                    if (string.IsNullOrEmpty(pn)) continue;
                    string spec = (JsonCodec.GetString(pd, "spec", "length") ?? "length").Trim().ToLowerInvariant();
                    paramIsLength[pn] = (spec == "length");
                    if (pd.TryGetValue("default", out var defVal) && TryExtractNumericMm(defVal, out double mm))
                        defaultVarsMm[pn] = mm;
                }

                var typeDefs = new List<Dictionary<string, object>>();
                if (def.TryGetValue("types", out var tObj) && tObj is IList<object> tList)
                    typeDefs.AddRange(tList.OfType<Dictionary<string, object>>());
                if (typeDefs.Count == 0)
                {
                    typeDefs.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["key"] = famName,
                        ["name"] = famName,
                        ["values"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    });
                }

                // Choose initial build type: prefer the type whose Width matches defaultVarsMm["Width"] (or first type)
                var firstTypeDef = typeDefs[0];
                if (defaultVarsMm.TryGetValue("Width", out double defW))
                {
                    var matching = typeDefs.FirstOrDefault(td =>
                    {
                        var v = JsonCodec.GetObject(td, "values");
                        return v != null && v.TryGetValue("Width", out var wObj) && TryExtractNumericMm(wObj, out double tw) && Math.Abs(tw - defW) < 1.0;
                    });
                    if (matching != null)
                        firstTypeDef = matching;
                }

                // Compute buildVarsMm = defaultVarsMm overlaid with firstTypeDef["values"]
                var buildVarsMm = new Dictionary<string, double>(defaultVarsMm, StringComparer.OrdinalIgnoreCase);
                var firstTypeVals = JsonCodec.GetObject(firstTypeDef, "values");
                if (firstTypeVals != null)
                {
                    foreach (var kv in firstTypeVals)
                    {
                        if (TryExtractNumericMm(kv.Value, out double mm))
                            buildVarsMm[kv.Key] = mm;
                    }
                }

                // Resolve subcategories for Doors / Windows
                Category subFrame = null, subPanel = null, subGlass = null, subPlanSwing = null;
                if (isDoor || isWindow || isCurtainWindow)
                {
                    var catObj = famDoc.Settings.Categories.get_Item(isDoor ? BuiltInCategory.OST_Doors : BuiltInCategory.OST_Windows);
                    if (catObj != null)
                    {
                        foreach (Category sc in catObj.SubCategories)
                        {
                            long sid = sc.Id.Value;
                            if (sid == (long)BuiltInCategory.OST_DoorsFrameMullionProjection || sid == (long)BuiltInCategory.OST_WindowsFrameMullionProjection)
                                subFrame = sc;
                            else if (sid == (long)BuiltInCategory.OST_DoorsPanelProjection)
                                subPanel = sc;
                            else if (sid == (long)BuiltInCategory.OST_DoorsGlassProjection || sid == (long)BuiltInCategory.OST_WindowsGlassProjection)
                                subGlass = sc;
                            else if (sc.Name.IndexOf("Swing", StringComparison.OrdinalIgnoreCase) >= 0 ||
                                     sc.Name.IndexOf("Поворот плана", StringComparison.OrdinalIgnoreCase) >= 0)
                                subPlanSwing = sc;
                        }
                    }
                }

                var paramSyms = new List<Dictionary<string, object>>();
                bool symsFromParametric = false;
                if (paramSpec != null && paramSpec.TryGetValue("symbols_2d", out var psObj) && psObj is IList<object> psList)
                {
                    paramSyms.AddRange(psList.OfType<Dictionary<string, object>>());
                    symsFromParametric = paramSyms.Count > 0;
                }
                if (paramSyms.Count == 0 && def.TryGetValue("symbols_2d", out var topSymObj) && topSymObj is IList<object> topSymList)
                    paramSyms.AddRange(topSymList.OfType<Dictionary<string, object>>());
                bool has2DSymbols = paramSyms.Count > 0;

                int compiledParametricForms = 0;
                int fallbackBakedForms = 0;
                int compiledSymbols = 0;
                int compiledNested = 0;
                int compiledConnectors = 0;
                var buildPrep = new BimmuxFailuresPreprocessor(autoResolveErrors: false);

                // ------------------------------------------------------------------
                // Transaction 1: Build parametric ReferencePlanes, Extrusions, Voids,
                //                SymbolicCurves, and all FamilyTypes
                // ------------------------------------------------------------------
                using (var ftx = new Transaction(famDoc, "bimmux: compile Tier 2 parametric family " + famName))
                {
                    var fopts = ftx.GetFailureHandlingOptions();
                    fopts.SetFailuresPreprocessor(buildPrep);
                    fopts.SetClearAfterRollback(true);
                    ftx.SetFailureHandlingOptions(fopts);
                    ftx.Start();

                    // Enforce millimeters display unit so bare numeric formula literals are 100% locale-independent (EN/RU/DE/JP/ZH)
                    try
                    {
                        var units = famDoc.GetUnits();
                        var lenFmt = units.GetFormatOptions(SpecTypeId.Length);
                        if (lenFmt.GetUnitTypeId() != UnitTypeId.Millimeters)
                        {
                            lenFmt.SetUnitTypeId(UnitTypeId.Millimeters);
                            units.SetFormatOptions(SpecTypeId.Length, lenFmt);
                            famDoc.SetUnits(units);
                        }
                    }
                    catch { }

                    // 1a. Set category on clean Generic Model template for non-wall-opening categories
                    if (!isWallOpening && Enum.TryParse<BuiltInCategory>(category, true, out var targetBic) &&
                        targetBic != BuiltInCategory.OST_GenericModel &&
                        targetBic != BuiltInCategory.OST_Doors &&
                        targetBic != BuiltInCategory.OST_Windows)
                    {
                        try
                        {
                            var targetCat = famDoc.Settings.Categories.get_Item(targetBic);
                            if (targetCat != null && famDoc.OwnerFamily != null && famDoc.OwnerFamily.FamilyCategory?.Id != targetCat.Id)
                                famDoc.OwnerFamily.FamilyCategory = targetCat;
                        }
                        catch { }
                    }

                    // 1a-bis. Apply Stage 3 family behavior flags (Shared, Work Plane-Based, Always Vertical, Cut with Voids)
                    ApplyFamilyOptionsFlags(famDoc, def, hosting);

                    // 1b. Strip pre-existing template trim extrusions (keep Opening, dummy Wall/Host slab, core ReferencePlanes)
                    if (!isFaceHosted)
                    {
                        var oldForms = new FilteredElementCollector(famDoc).OfClass(typeof(GenericForm)).Cast<GenericForm>().Select(g => g.Id).ToList();
                        if (oldForms.Count > 0)
                            famDoc.Delete(oldForms);
                    }

                    // 1c. Create/rename initial type (avoiding ghost blank " " type in Door/Window .rft)
                    string firstTypeName = JsonCodec.GetString(firstTypeDef, "name")?.Trim();
                    if (string.IsNullOrEmpty(firstTypeName)) firstTypeName = famName;
                    if (famMgr.CurrentType == null)
                        famMgr.NewType(firstTypeName);
                    else if (famMgr.Types.Size == 1 && string.IsNullOrWhiteSpace(famMgr.CurrentType.Name))
                        famMgr.RenameCurrentType(firstTypeName);
                    else
                    {
                        FamilyType foundFirst = null;
                        foreach (FamilyType ft in famMgr.Types)
                            if (string.Equals(ft.Name, firstTypeName, StringComparison.OrdinalIgnoreCase)) { foundFirst = ft; break; }
                        famMgr.CurrentType = foundFirst ?? famMgr.NewType(firstTypeName);
                    }

                    // 1d. Bind parameters (aliasing Width/Height/Sill Height to built-in template params on Doors/Windows!)
                    var aliasDefs = new List<Dictionary<string, object>>();
                    var paramMap = new Dictionary<string, FamilyParameter>(StringComparer.OrdinalIgnoreCase);
                    var revitNameMap = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);

                    if (pBuiltInWidth != null)
                    {
                        paramMap["Width"] = pBuiltInWidth;
                        revitNameMap["Width"] = pBuiltInWidth.Definition.Name;
                    }
                    if (pBuiltInHeight != null)
                    {
                        paramMap["Height"] = pBuiltInHeight;
                        revitNameMap["Height"] = pBuiltInHeight.Definition.Name;
                    }
                    if (pBuiltInSill != null)
                    {
                        paramMap["Sill Height"] = pBuiltInSill;
                        revitNameMap["Sill Height"] = pBuiltInSill.Definition.Name;
                    }

                    foreach (var pd in paramDefs)
                    {
                        string pn = JsonCodec.GetString(pd, "name")?.Trim();
                        if (string.IsNullOrEmpty(pn)) continue;
                        if (paramMap.ContainsKey(pn)) continue; // Already aliased to built-in template param
                        aliasDefs.Add(pd);
                    }

                    var boundCustom = BindFamilyParametersSafe(b, famDoc, famMgr, aliasDefs, docSharedNames, key);
                    foreach (var kv in boundCustom)
                    {
                        if (!paramMap.ContainsKey(kv.Key))
                            paramMap[kv.Key] = kv.Value;
                        if (!revitNameMap.ContainsKey(kv.Key) && kv.Value?.Definition?.Name != null)
                            revitNameMap[kv.Key] = kv.Value.Definition.Name;
                    }
                    BindFamilyTypeParameters(famDoc, famMgr, paramDefs, paramMap, revitNameMap);

                    // Track all instance parameters (Revit forbids Type helper parameters referencing Instance parameters!)
                    var instanceParamNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "Wall Thickness" };
                    foreach (var kv in paramMap)
                    {
                        if (kv.Value != null && kv.Value.IsInstance)
                            instanceParamNames.Add(kv.Key);
                    }

                    // Apply default + first-type values before creating constrained geometry
                    ApplyTypeValuesToFamilyManager(b, famDoc, famMgr, paramDefs, paramMap, firstTypeVals, key);
                    famDoc.Regenerate();

                    // Read actual dummy wall width / sill after regen
                    if (dummyWall != null)
                    {
                        halfWallFt = dummyWall.Width * 0.5;
                        buildVarsMm["Wall Thickness"] = dummyWall.Width * Tier2FtToMm;
                    }

                    // 1e. Create star-topology anchor planes at X = -5000 mm and Y = -5000 mm (locked to CenterLR / CenterFB)
                    double anchorFt = Tier2AnchorOffsetMm * Tier2MmToFt;
                    var rpAnchorX = famDoc.FamilyCreate.NewReferencePlane(
                        new XYZ(-anchorFt, -10.0, 0.0), new XYZ(-anchorFt, 10.0, 0.0), XYZ.BasisZ, planView);
                    rpAnchorX.Name = "_bm_anchor_x";
                    rpAnchorX.get_Parameter(BuiltInParameter.ELEM_REFERENCE_NAME)?.Set(12);

                    var rpAnchorY = famDoc.FamilyCreate.NewReferencePlane(
                        new XYZ(-10.0, -anchorFt, 0.0), new XYZ(10.0, -anchorFt, 0.0), XYZ.BasisZ, planView);
                    rpAnchorY.Name = "_bm_anchor_y";
                    rpAnchorY.get_Parameter(BuiltInParameter.ELEM_REFERENCE_NAME)?.Set(12);

                    famDoc.Regenerate();

                    var raAx = new ReferenceArray();
                    raAx.Append(rpAnchorX.GetReference());
                    raAx.Append(rpCenterLR.GetReference());
                    var dimAx = famDoc.FamilyCreate.NewDimension(planView, Line.CreateBound(new XYZ(-anchorFt, 8.0, 0.0), new XYZ(0.0, 8.0, 0.0)), raAx);
                    dimAx.IsLocked = true;

                    var raAy = new ReferenceArray();
                    raAy.Append(rpAnchorY.GetReference());
                    raAy.Append(rpCenterFB.GetReference());
                    var dimAy = famDoc.FamilyCreate.NewDimension(planView, Line.CreateBound(new XYZ(-8.0, -anchorFt, 0.0), new XYZ(-8.0, 0.0, 0.0)), raAy);
                    dimAy.IsLocked = true;

                    // Eagerly create Instance Reporting Parameter for `Wall Thickness` directly on Host Wall faces
                    // (Revit ONLY allows Reporting Parameters in formulas when dimensioned to Host Wall faces,
                    // NOT ReferencePlanes! Creating it before the per-form SubTransaction loop also guarantees
                    // a rolled-back SubTransaction can never invalidate it.)
                    FamilyParameter pWallThickReport = null;
                    if (dummyWall != null)
                    {
                        try
                        {
                            var extFaces = HostObjectUtils.GetSideFaces(dummyWall, ShellLayerType.Exterior);
                            var intFaces = HostObjectUtils.GetSideFaces(dummyWall, ShellLayerType.Interior);
                            if (extFaces != null && extFaces.Count > 0 && intFaces != null && intFaces.Count > 0)
                            {
                                pWallThickReport = famMgr.AddParameter("_bm_wall_thick", GroupTypeId.Geometry, SpecTypeId.Length, isInstance: true);
                                var raWt = new ReferenceArray();
                                raWt.Append(intFaces[0]);
                                raWt.Append(extFaces[0]);
                                var dimWt = famDoc.FamilyCreate.NewDimension(planView, Line.CreateBound(new XYZ(-6.0, -halfWallFt, 0.0), new XYZ(-6.0, halfWallFt, 0.0)), raWt);
                                dimWt.FamilyLabel = pWallThickReport;
                                famMgr.MakeReporting(pWallThickReport);
                                revitNameMap["Wall Thickness"] = pWallThickReport.Definition.Name;
                            }
                        }
                        catch { pWallThickReport = null; }
                    }

                    void EnsureWallThicknessReportingParam()
                    {
                        if (pWallThickReport == null)
                            throw new InvalidOperationException("Wall Thickness reporting parameter unavailable on this family template.");
                    }

                    // Deduplicated lowered ReferencePlane and Z/Vis formula parameter caches
                    var xPlanes = new Dictionary<string, ReferencePlane>(StringComparer.OrdinalIgnoreCase);
                    var yPlanes = new Dictionary<string, ReferencePlane>(StringComparer.OrdinalIgnoreCase);
                    var zParams = new Dictionary<string, FamilyParameter>(StringComparer.OrdinalIgnoreCase);
                    var visParams = new Dictionary<string, FamilyParameter>(StringComparer.OrdinalIgnoreCase);
                    int helperSeq = 0;

                    var knownNames = paramMap.Keys.Concat(buildVarsMm.Keys).Distinct(StringComparer.OrdinalIgnoreCase).ToList();

                    ReferencePlane GetOrCreateAxisPlane(char axis, string rawExpr, out double evalMm)
                    {
                        string normKey = ParametricFormulaEngine.NormalizeExprKey(rawExpr);
                        var ast = ParametricFormulaEngine.Parse(rawExpr, knownNames);
                        evalMm = ParametricFormulaEngine.Evaluate(ast, buildVarsMm);

                        // Reuse exact template datums whenever possible
                        var canon = ParametricFormulaEngine.DetectCanonicalDatum(rawExpr);
                        if (axis == 'x')
                        {
                            if (canon == ParametricFormulaEngine.CanonicalDatum.Zero) return rpCenterLR;
                            if (canon == ParametricFormulaEngine.CanonicalDatum.NegHalfWidth && rpLeft != null) return rpLeft;
                            if (canon == ParametricFormulaEngine.CanonicalDatum.PosHalfWidth && rpRight != null) return rpRight;
                            if (xPlanes.TryGetValue(normKey, out var cachedX)) return cachedX;
                        }
                        else
                        {
                            if (canon == ParametricFormulaEngine.CanonicalDatum.Zero) return rpCenterFB;
                            if (canon == ParametricFormulaEngine.CanonicalDatum.NegHalfWallThickness && rpIntWall != null) return rpIntWall;
                            if (canon == ParametricFormulaEngine.CanonicalDatum.PosHalfWallThickness && rpExtWall != null) return rpExtWall;
                            if (yPlanes.TryGetValue(normKey, out var cachedY)) return cachedY;
                        }

                        // Pre-check if formula references Wall Thickness so `_bm_wall_thick` exists before SetFormula
                        string previewRevit = ParametricFormulaEngine.TranspileToRevitFormula(
                            ast, revitNameMap, paramIsLength, expectLength: true, out bool usesWt);
                        if (usesWt)
                        {
                            EnsureWallThicknessReportingParam();
                            previewRevit = ParametricFormulaEngine.TranspileToRevitFormula(
                                ast, revitNameMap, paramIsLength, expectLength: true, out usesWt);
                        }

                        double coordFt = evalMm * Tier2MmToFt;
                        if (Tier2AnchorOffsetMm + evalMm <= 10.0)
                            throw new InvalidOperationException($"Coordinate {evalMm:F1} mm exceeds -5000 mm anchor envelope.");

                        helperSeq++;
                        ReferencePlane rp;
                        Dimension dim;
                        if (axis == 'x')
                        {
                            rp = famDoc.FamilyCreate.NewReferencePlane(
                                new XYZ(coordFt, -4.0, 0.0), new XYZ(coordFt, 4.0, 0.0), XYZ.BasisZ, planView);
                            rp.Name = $"_bm_x_{helperSeq}";
                            rp.get_Parameter(BuiltInParameter.ELEM_REFERENCE_NAME)?.Set(12);
                            famDoc.Regenerate();

                            double dimY = 3.0 + (helperSeq % 8) * 0.4;
                            var ra = new ReferenceArray();
                            ra.Append(rpAnchorX.GetReference());
                            ra.Append(rp.GetReference());
                            dim = famDoc.FamilyCreate.NewDimension(planView, Line.CreateBound(new XYZ(-anchorFt, dimY, 0.0), new XYZ(coordFt, dimY, 0.0)), ra);
                        }
                        else
                        {
                            rp = famDoc.FamilyCreate.NewReferencePlane(
                                new XYZ(-4.0, coordFt, 0.0), new XYZ(4.0, coordFt, 0.0), XYZ.BasisZ, planView);
                            rp.Name = $"_bm_y_{helperSeq}";
                            rp.get_Parameter(BuiltInParameter.ELEM_REFERENCE_NAME)?.Set(12);
                            famDoc.Regenerate();

                            double dimX = -3.0 - (helperSeq % 8) * 0.4;
                            var ra = new ReferenceArray();
                            ra.Append(rpAnchorY.GetReference());
                            ra.Append(rp.GetReference());
                            dim = famDoc.FamilyCreate.NewDimension(planView, Line.CreateBound(new XYZ(dimX, -anchorFt, 0.0), new XYZ(dimX, coordFt, 0.0)), ra);
                        }

                        if (ParametricFormulaEngine.IsConstant(ast, out _))
                        {
                            dim.IsLocked = true;
                        }
                        else
                        {
                            string pName = $"_bm_{axis}_{helperSeq}";
                            bool hpIsInstance = usesWt || ParametricFormulaEngine.ReferencesAnyParameter(ast, instanceParamNames);
                            var hp = famMgr.AddParameter(pName, GroupTypeId.Constraints, SpecTypeId.Length, isInstance: hpIsInstance);
                            string formula = $"{ParametricFormulaEngine.FormatMmLiteral(Tier2AnchorOffsetMm)} + ({previewRevit})";
                            famMgr.SetFormula(hp, formula);
                            dim.FamilyLabel = hp;
                        }

                        if (axis == 'x') xPlanes[normKey] = rp;
                        else yPlanes[normKey] = rp;
                        return rp;
                    }

                    FamilyParameter GetOrCreateZFormulaParam(string rawExpr, out double evalZFt)
                    {
                        string normKey = ParametricFormulaEngine.NormalizeExprKey(rawExpr);
                        var ast = ParametricFormulaEngine.Parse(rawExpr, knownNames);
                        double evalMm = ParametricFormulaEngine.Evaluate(ast, buildVarsMm);

                        double sillMm = 0.0;
                        if (isWindow && pBuiltInSill != null)
                        {
                            double? curSill = famMgr.CurrentType?.AsDouble(pBuiltInSill);
                            sillMm = (curSill ?? (800.0 * Tier2MmToFt)) * Tier2FtToMm;
                        }
                        evalZFt = (evalMm + sillMm) * Tier2MmToFt;

                        if (!isWindow)
                        {
                            if (ParametricFormulaEngine.IsConstant(ast, out _))
                                return null; // Use constant StartOffset/EndOffset directly
                            string single = ParametricFormulaEngine.TryGetSingleParamName(ast);
                            if (single != null && paramMap.TryGetValue(single, out var directFp))
                                return directFp;
                        }
                        else if (pBuiltInSill != null && ParametricFormulaEngine.DetectCanonicalDatum(rawExpr) == ParametricFormulaEngine.CanonicalDatum.Zero)
                        {
                            return pBuiltInSill;
                        }

                        if (zParams.TryGetValue(normKey, out var cachedZ))
                            return cachedZ;

                        string revitExpr = ParametricFormulaEngine.TranspileToRevitFormula(
                            ast, revitNameMap, paramIsLength, expectLength: true, out bool usesWt);
                        if (usesWt)
                        {
                            EnsureWallThicknessReportingParam();
                            revitExpr = ParametricFormulaEngine.TranspileToRevitFormula(
                                ast, revitNameMap, paramIsLength, expectLength: true, out usesWt);
                        }

                        helperSeq++;
                        string zpName = $"_bm_z_{helperSeq}";
                        bool zpIsInstance = usesWt || ParametricFormulaEngine.ReferencesAnyParameter(ast, instanceParamNames);
                        var zp = famMgr.AddParameter(zpName, GroupTypeId.Constraints, SpecTypeId.Length, isInstance: zpIsInstance);
                        string finalFormula = (isWindow && pBuiltInSill != null)
                            ? $"{pBuiltInSill.Definition.Name} + ({revitExpr})"
                            : revitExpr;
                        famMgr.SetFormula(zp, finalFormula);
                        zParams[normKey] = zp;
                        return zp;
                    }

                    FamilyParameter GetOrCreateVisibilityParam(string rawVisExpr)
                    {
                        string trimmedVis = (rawVisExpr ?? string.Empty).Trim();
                        if (!string.IsNullOrEmpty(trimmedVis) &&
                            trimmedVis.IndexOfAny(new[] { '<', '>', '=', '!', '+', '-', '*', '/', '(', ')', ',' }) < 0 &&
                            paramMap.TryGetValue(trimmedVis, out var directVisFp) &&
                            directVisFp?.Definition?.GetDataType() == SpecTypeId.Boolean.YesNo)
                        {
                            return directVisFp;
                        }

                        string normKey = ParametricFormulaEngine.NormalizeExprKey(rawVisExpr);
                        if (visParams.TryGetValue(normKey, out var cachedV))
                            return cachedV;

                        var ast = ParametricFormulaEngine.Parse(rawVisExpr, knownNames);
                        string revitExpr = ParametricFormulaEngine.TranspileToRevitFormula(
                            ast, revitNameMap, paramIsLength, expectLength: false, out bool usesWt);
                        if (usesWt)
                        {
                            EnsureWallThicknessReportingParam();
                            revitExpr = ParametricFormulaEngine.TranspileToRevitFormula(
                                ast, revitNameMap, paramIsLength, expectLength: false, out usesWt);
                        }

                        helperSeq++;
                        string vpName = $"_bm_vis_{helperSeq}";
                        bool vpIsInstance = usesWt || ParametricFormulaEngine.ReferencesAnyParameter(ast, instanceParamNames);
                        var vp = famMgr.AddParameter(vpName, GroupTypeId.Visibility, SpecTypeId.Boolean.YesNo, isInstance: vpIsInstance);
                        famMgr.SetFormula(vp, revitExpr);
                        visParams[normKey] = vp;
                        return vp;
                    }

                    // 1f. Create SketchPlane on Ref. Level and compile every form with per-form SubTransaction fallback!
                    var refSketchPlane = SketchPlane.Create(famDoc, refLevel.GetPlaneReference());
                    SketchPlane xzSketchPlane = null;
                    SketchPlane yzSketchPlane = null;
                    var localCtx = b.Ctx.CreateLocalZeroOrigin();
                    var compiledFormsById = new Dictionary<string, CombinableElement>(StringComparer.OrdinalIgnoreCase);
                    var compiledFormMaterialKey = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
                    var failedForms = new List<Dictionary<string, object>>();
                    var fallbackFreeFormIds = new HashSet<long>();
                    int expectedSolidForms = 0;
                    int expectedMaterializedForms = 0;
                    double expectedFallbackVolM3 = 0.0;
                    int expectedVolMeshCount = 0;

                    // A void whose targets have different materials is queued again once per extra material (see SplitVoidForRemainingMaterials).
                    var formQueue = new List<Dictionary<string, object>>(formDefs);
                    for (int formIdx = 0; formIdx < formQueue.Count; formIdx++)
                    {
                        var fd = formQueue[formIdx];
                        string formId = JsonCodec.GetString(fd, "id", "form");
                        string formKind = (JsonCodec.GetString(fd, "kind", "box_extrusion") ?? "box_extrusion").Trim().ToLowerInvariant();
                        bool isVoid = JsonCodec.GetBool(fd, "is_void", false);
                        string matParamName = JsonCodec.GetString(fd, "material_param");
                        string fixedMatName = JsonCodec.GetString(fd, "material");
                        string subcatTag = (JsonCodec.GetString(fd, "subcategory", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                        string visExpr = JsonCodec.GetString(fd, "visible");

                        if (!isVoid)
                        {
                            expectedSolidForms++;
                            var fbMeshForAudit = fd.TryGetValue("fallback_mesh", out var fbmA) ? fbmA as Dictionary<string, object> : null;
                            string resolvedMatCheck = ResolveFormMaterialName(fd, fbMeshForAudit, firstTypeVals, paramDefs, out string mpCheck);
                            if (!string.IsNullOrWhiteSpace(resolvedMatCheck) || !string.IsNullOrWhiteSpace(mpCheck))
                                expectedMaterializedForms++;
                            if (fbMeshForAudit != null)
                            {
                                double mv = ComputeMeshVolumeM3(fbMeshForAudit, 0.001);
                                if (mv > 1e-9)
                                {
                                    expectedFallbackVolM3 += mv;
                                    expectedVolMeshCount++;
                                }
                            }
                        }

                        bool formCompiled = false;
                        if (formKind == "box_extrusion")
                        {
                            // Snapshot deduplication maps so a rolled-back SubTransaction never leaves deleted elements cached
                            var snapX = new HashSet<string>(xPlanes.Keys, StringComparer.OrdinalIgnoreCase);
                            var snapY = new HashSet<string>(yPlanes.Keys, StringComparer.OrdinalIgnoreCase);
                            var snapZ = new HashSet<string>(zParams.Keys, StringComparer.OrdinalIgnoreCase);
                            var snapV = new HashSet<string>(visParams.Keys, StringComparer.OrdinalIgnoreCase);

                            using (var stx = new SubTransaction(famDoc))
                            {
                                stx.Start();
                                try
                                {
                                    string x0Expr = ReadExprString(fd, "x0");
                                    string x1Expr = ReadExprString(fd, "x1");
                                    string y0Expr = ReadExprString(fd, "y0");
                                    string y1Expr = ReadExprString(fd, "y1");
                                    string z0Expr = ReadExprString(fd, "z0");
                                    string z1Expr = ReadExprString(fd, "z1");

                                    var rpX0 = GetOrCreateAxisPlane('x', x0Expr, out double x0Mm);
                                    var rpX1 = GetOrCreateAxisPlane('x', x1Expr, out double x1Mm);
                                    var rpY0 = GetOrCreateAxisPlane('y', y0Expr, out double y0Mm);
                                    var rpY1 = GetOrCreateAxisPlane('y', y1Expr, out double y1Mm);

                                    if (x0Mm > x1Mm) { var tp = rpX0; rpX0 = rpX1; rpX1 = tp; double tv = x0Mm; x0Mm = x1Mm; x1Mm = tv; }
                                    if (y0Mm > y1Mm) { var tp = rpY0; rpY0 = rpY1; rpY1 = tp; double tv = y0Mm; y0Mm = y1Mm; y1Mm = tv; }

                                    var fpZ0 = GetOrCreateZFormulaParam(z0Expr, out double z0Ft);
                                    var fpZ1 = GetOrCreateZFormulaParam(z1Expr, out double z1Ft);
                                    if (z0Ft > z1Ft) { var tf = fpZ0; fpZ0 = fpZ1; fpZ1 = tf; double tv = z0Ft; z0Ft = z1Ft; z1Ft = tv; }

                                    double x0Ft = x0Mm * Tier2MmToFt;
                                    double x1Ft = x1Mm * Tier2MmToFt;
                                    double y0Ft = y0Mm * Tier2MmToFt;
                                    double y1Ft = y1Mm * Tier2MmToFt;

                                    if ((x1Ft - x0Ft) < famDoc.Application.ShortCurveTolerance ||
                                        (y1Ft - y0Ft) < famDoc.Application.ShortCurveTolerance ||
                                        (z1Ft - z0Ft) < famDoc.Application.ShortCurveTolerance)
                                    {
                                        throw new InvalidOperationException($"Degenerate box dimensions on {formId}.");
                                    }

                                    var profile = MakeRectCurveArrArray(x0Ft, y0Ft, x1Ft, y1Ft, 0.0);
                                    var ext = famDoc.FamilyCreate.NewExtrusion(!isVoid, profile, refSketchPlane,
                                        ComputeInitialExtrusionEndFt(z0Ft, z1Ft, famDoc.Application.ShortCurveTolerance));
                                    ext.StartOffset = z0Ft;
                                    ext.EndOffset = z1Ft;

                                    if (fpZ0 != null)
                                        famMgr.AssociateElementParameterToFamilyParameter(ext.get_Parameter(BuiltInParameter.EXTRUSION_START_PARAM), fpZ0);
                                    if (fpZ1 != null)
                                        famMgr.AssociateElementParameterToFamilyParameter(ext.get_Parameter(BuiltInParameter.EXTRUSION_END_PARAM), fpZ1);

                                    if (!isVoid)
                                    {
                                        if (subcatTag == "frame" && subFrame != null) ext.Subcategory = subFrame;
                                        else if (subcatTag == "panel" && subPanel != null) ext.Subcategory = subPanel;
                                        else if (subcatTag == "glass" && subGlass != null) ext.Subcategory = subGlass;

                                        if (!string.IsNullOrWhiteSpace(matParamName) && paramMap.TryGetValue(matParamName, out var matFp))
                                        {
                                            var mp = ext.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
                                            if (mp != null)
                                                famMgr.AssociateElementParameterToFamilyParameter(mp, matFp);
                                        }
                                        else if (!string.IsNullOrWhiteSpace(fixedMatName))
                                        {
                                            var matId = ResolveOrCreateFamilyMaterial(b, famDoc, fixedMatName, key);
                                            if (matId != null && matId != ElementId.InvalidElementId)
                                                ext.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM)?.Set(matId);
                                        }

                                        // Conditional visibility formula (e.g. Bed single vs double pillows)
                                        if (!string.IsNullOrWhiteSpace(visExpr))
                                        {
                                            var visFp = GetOrCreateVisibilityParam(visExpr);
                                            var ivp = ext.get_Parameter(BuiltInParameter.IS_VISIBLE_PARAM);
                                            if (ivp != null)
                                                famMgr.AssociateElementParameterToFamilyParameter(ivp, visFp);
                                        }

                                        // ARC-66 Visual QA cut-plane visibility rules for Doors & Windows:
                                        // 1) Any Door/Window solid above cut plane (z0 >= 1200 mm relative to sill/floor, e.g. HeadJamb)
                                        //    must set IsShownInPlanRCPCut = false so it doesn't mask side jambs in Floor Plan HLR.
                                        // 2) On Doors with 2D Plan Swing, hide closed 3D Door Leaf and Handles in Plan/RCP cut.
                                        double relZ0Mm = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(z0Expr, knownNames), buildVarsMm);
                                        double relZ1Mm = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(z1Expr, knownNames), buildVarsMm);
                                        bool explicitHide = fd.ContainsKey("hide_in_plan_cut") && JsonCodec.GetBool(fd, "hide_in_plan_cut", false);
                                        bool hideHeadAboveCut = (isDoor || isWindow) && relZ0Mm >= 1200.0;
                                        bool hideDoorLeafOrHandle = isDoor && has2DSymbols &&
                                            (subcatTag == "panel" || (string.IsNullOrEmpty(subcatTag) && relZ0Mm >= 500.0 && relZ1Mm <= 1500.0));

                                        if (explicitHide || hideHeadAboveCut || hideDoorLeafOrHandle)
                                        {
                                            var fev = ext.GetVisibility();
                                            fev.IsShownInPlanRCPCut = false;
                                            ext.SetVisibility(fev);
                                        }
                                    }

                                    famDoc.Regenerate();

                                    // Lock all 4 vertical planar side faces of the Extrusion to the lowered ReferencePlanes
                                    AlignExtrusionSideFaces(famDoc, planView, ext, rpX0, rpX1, rpY0, rpY1, x0Ft, x1Ft, y0Ft, y1Ft, formId);

                                    // NewExtrusion/NewBlend(isSolid: false) creates an uncut void until it is combined with its targets.
                                    var voidCut = isVoid ? CombineVoidWithTargets(famDoc, fd, ext, compiledFormsById, compiledFormMaterialKey) : null;

                                    stx.Commit();
                                    if (!isVoid)
                                    {
                                        compiledFormsById[formId] = ext;
                                        compiledFormMaterialKey[formId] = FormMaterialKey(matParamName, fixedMatName);
                                    }
                                    else
                                    {
                                        voidCut.RegisterResult(compiledFormsById);
                                        formQueue.InsertRange(formIdx + 1, SplitVoidForRemainingMaterials(fd, voidCut.RemainingGroups));
                                    }
                                    if (!fd.ContainsKey(VoidMaterialCopyKey))
                                        compiledParametricForms++;
                                    formCompiled = true;
                                }
                                catch (Exception ex)
                                {
                                    stx.RollBack();
                                    foreach (var k in xPlanes.Keys.Where(k => !snapX.Contains(k)).ToList()) xPlanes.Remove(k);
                                    foreach (var k in yPlanes.Keys.Where(k => !snapY.Contains(k)).ToList()) yPlanes.Remove(k);
                                    foreach (var k in zParams.Keys.Where(k => !snapZ.Contains(k)).ToList()) zParams.Remove(k);
                                    foreach (var k in visParams.Keys.Where(k => !snapV.Contains(k)).ToList()) visParams.Remove(k);
                                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["source"] = "tier2_per_form_fallback",
                                        ["severity"] = "warning",
                                        ["sync_key"] = key,
                                        ["message"] = $"Form '{formId}' in '{famName}' fell back to FreeFormElement: {ex.Message}"
                                    });
                                }
                            }
                        }
                        else if (formKind == "polygon_extrusion" &&
                                 ParametricFormulaEngine.TryEvaluatePolygonExtrusion(fd, buildVarsMm, out var evalPoly))
                        {
                            var snapZ = new HashSet<string>(zParams.Keys, StringComparer.OrdinalIgnoreCase);
                            var snapV = new HashSet<string>(visParams.Keys, StringComparer.OrdinalIgnoreCase);

                            using (var stx = new SubTransaction(famDoc))
                            {
                                stx.Start();
                                try
                                {
                                    double sillMm = 0.0;
                                    if (isWindow && pBuiltInSill != null)
                                    {
                                        double? curSill = famMgr.CurrentType?.AsDouble(pBuiltInSill);
                                        sillMm = (curSill ?? (800.0 * Tier2MmToFt)) * Tier2FtToMm;
                                    }

                                    SketchPlane targetPlane;
                                    if (evalPoly.Plane == "xz")
                                    {
                                        if (xzSketchPlane == null)
                                            xzSketchPlane = SketchPlane.Create(famDoc, Plane.CreateByOriginAndBasis(XYZ.Zero, XYZ.BasisX, XYZ.BasisZ));
                                        targetPlane = xzSketchPlane;
                                    }
                                    else if (evalPoly.Plane == "yz")
                                    {
                                        if (yzSketchPlane == null)
                                            yzSketchPlane = SketchPlane.Create(famDoc, Plane.CreateByOriginAndBasis(XYZ.Zero, XYZ.BasisY, XYZ.BasisZ));
                                        targetPlane = yzSketchPlane;
                                    }
                                    else
                                    {
                                        targetPlane = refSketchPlane;
                                    }

                                    double shortTol = famDoc.Application.ShortCurveTolerance;
                                    var profileArr = new CurveArrArray();
                                    if (evalPoly.HasExactCurves)
                                    {
                                        foreach (var curveLoop in evalPoly.CurveLoops)
                                            profileArr.Append(BuildRevitExtrusionCurveArray(curveLoop, evalPoly.Plane, sillMm, shortTol));
                                    }
                                    else
                                    {
                                        foreach (var loop2d in evalPoly.LoopsMm)
                                        {
                                            var pts3d = new List<XYZ>(loop2d.Count);
                                            foreach (var (uMm, vMm) in loop2d)
                                            {
                                                var (px, py, pz) = ParametricFormulaEngine.ProjectExtrusionSketchPoint3DMm(evalPoly.Plane, uMm, vMm, sillMm);
                                                var pt = new XYZ(px * Tier2MmToFt, py * Tier2MmToFt, pz * Tier2MmToFt);

                                                if (pts3d.Count == 0 || pts3d[pts3d.Count - 1].DistanceTo(pt) > shortTol)
                                                    pts3d.Add(pt);
                                            }
                                            if (pts3d.Count >= 2 && pts3d[0].DistanceTo(pts3d[pts3d.Count - 1]) <= shortTol)
                                                pts3d.RemoveAt(pts3d.Count - 1);
                                            if (pts3d.Count < 3)
                                                throw new InvalidOperationException($"Degenerate polygon loop on {formId}.");

                                            var ca = new CurveArray();
                                            for (int i = 0; i < pts3d.Count; i++)
                                                ca.Append(Line.CreateBound(pts3d[i], pts3d[(i + 1) % pts3d.Count]));
                                            profileArr.Append(ca);
                                        }
                                    }

                                    double startFt = (evalPoly.FromMm + (evalPoly.Plane == "xy" ? sillMm : 0.0)) * Tier2MmToFt;
                                    double endFt = (evalPoly.ToMm + (evalPoly.Plane == "xy" ? sillMm : 0.0)) * Tier2MmToFt;
                                    if ((endFt - startFt) < shortTol)
                                        throw new InvalidOperationException($"Degenerate extrusion depth on {formId}.");

                                    double initEndFt = ComputeInitialExtrusionEndFt(startFt, endFt, shortTol);
                                    var ext = famDoc.FamilyCreate.NewExtrusion(!isVoid, profileArr, targetPlane, initEndFt);
                                    ext.StartOffset = startFt;
                                    ext.EndOffset = endFt;

                                    if (evalPoly.Plane == "xy")
                                    {
                                        string fExpr = ReadExprString(fd, "from");
                                        string tExpr = ReadExprString(fd, "to");
                                        var fpStart = GetOrCreateZFormulaParam(fExpr, out double fFt);
                                        var fpEnd = GetOrCreateZFormulaParam(tExpr, out double tFt);
                                        if (fFt > tFt) { var tmp = fpStart; fpStart = fpEnd; fpEnd = tmp; }
                                        if (fpStart != null)
                                            famMgr.AssociateElementParameterToFamilyParameter(ext.get_Parameter(BuiltInParameter.EXTRUSION_START_PARAM), fpStart);
                                        if (fpEnd != null)
                                            famMgr.AssociateElementParameterToFamilyParameter(ext.get_Parameter(BuiltInParameter.EXTRUSION_END_PARAM), fpEnd);
                                    }

                                    if (!isVoid)
                                    {
                                        if (subcatTag == "frame" && subFrame != null) ext.Subcategory = subFrame;
                                        else if (subcatTag == "panel" && subPanel != null) ext.Subcategory = subPanel;
                                        else if (subcatTag == "glass" && subGlass != null) ext.Subcategory = subGlass;

                                        if (!string.IsNullOrWhiteSpace(matParamName) && paramMap.TryGetValue(matParamName, out var matFp))
                                        {
                                            var mp = ext.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
                                            if (mp != null)
                                                famMgr.AssociateElementParameterToFamilyParameter(mp, matFp);
                                        }
                                        else if (!string.IsNullOrWhiteSpace(fixedMatName))
                                        {
                                            var matId = ResolveOrCreateFamilyMaterial(b, famDoc, fixedMatName, key);
                                            if (matId != null && matId != ElementId.InvalidElementId)
                                                ext.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM)?.Set(matId);
                                        }

                                        if (!string.IsNullOrWhiteSpace(visExpr))
                                        {
                                            var visFp = GetOrCreateVisibilityParam(visExpr);
                                            var ivp = ext.get_Parameter(BuiltInParameter.IS_VISIBLE_PARAM);
                                            if (ivp != null)
                                                famMgr.AssociateElementParameterToFamilyParameter(ivp, visFp);
                                        }

                                        bool explicitHide = fd.ContainsKey("hide_in_plan_cut") && JsonCodec.GetBool(fd, "hide_in_plan_cut", false);
                                        bool hideHeadAboveCut = (isDoor || isWindow) && evalPoly.MinZMm >= 1200.0;
                                        bool hideDoorLeafOrHandle = isDoor && has2DSymbols &&
                                            (subcatTag == "panel" || (string.IsNullOrEmpty(subcatTag) && evalPoly.MinZMm >= 500.0 && evalPoly.MaxZMm <= 1500.0));

                                        if (explicitHide || hideHeadAboveCut || hideDoorLeafOrHandle)
                                        {
                                            var fev = ext.GetVisibility();
                                            fev.IsShownInPlanRCPCut = false;
                                            ext.SetVisibility(fev);
                                        }
                                    }

                                    famDoc.Regenerate();

                                    // NewExtrusion/NewBlend(isSolid: false) creates an uncut void until it is combined with its targets.
                                    var voidCut = isVoid ? CombineVoidWithTargets(famDoc, fd, ext, compiledFormsById, compiledFormMaterialKey) : null;

                                    stx.Commit();
                                    if (!isVoid)
                                    {
                                        compiledFormsById[formId] = ext;
                                        compiledFormMaterialKey[formId] = FormMaterialKey(matParamName, fixedMatName);
                                    }
                                    else
                                    {
                                        voidCut.RegisterResult(compiledFormsById);
                                        formQueue.InsertRange(formIdx + 1, SplitVoidForRemainingMaterials(fd, voidCut.RemainingGroups));
                                    }
                                    if (!fd.ContainsKey(VoidMaterialCopyKey))
                                        compiledParametricForms++;
                                    formCompiled = true;
                                }
                                catch (Exception ex)
                                {
                                    stx.RollBack();
                                    foreach (var k in zParams.Keys.Where(k => !snapZ.Contains(k)).ToList()) zParams.Remove(k);
                                    foreach (var k in visParams.Keys.Where(k => !snapV.Contains(k)).ToList()) visParams.Remove(k);
                                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["source"] = "tier2_per_form_fallback",
                                        ["severity"] = "warning",
                                        ["sync_key"] = key,
                                        ["message"] = $"Polygon form '{formId}' in '{famName}' fell back to FreeFormElement: {ex.Message}"
                                    });
                                }
                            }
                        }
                        else if (formKind == "blend")
                        {
                            if (!ParametricFormulaEngine.TryEvaluateBlend(fd, buildVarsMm, out var evalBlend, out string blendErr))
                            {
                                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["source"] = "tier2_blend_failed",
                                    ["severity"] = "warning",
                                    ["sync_key"] = key,
                                    ["form_id"] = formId,
                                    ["message"] = $"Blend form '{formId}' in family '{famName}' could not be evaluated ({blendErr}); attempting fallback."
                                });
                            }
                            else
                            {
                                var snapV = new HashSet<string>(visParams.Keys, StringComparer.OrdinalIgnoreCase);
                                using (var stx = new SubTransaction(famDoc))
                                {
                                    stx.Start();
                                    try
                                    {
                                        double sillMm = 0.0;
                                        if (isWindow && pBuiltInSill != null)
                                        {
                                            double? curSill = famMgr.CurrentType?.AsDouble(pBuiltInSill);
                                            sillMm = (curSill ?? (800.0 * Tier2MmToFt)) * Tier2FtToMm;
                                        }

                                        double shortTol = famDoc.Application.ShortCurveTolerance;
                                        var planeSpec = ParametricFormulaEngine.ComputeBlendPlaneSpecFt(
                                            evalBlend.Plane, evalBlend.BottomMm, evalBlend.TopMm, sillMm);
                                        if (planeSpec.SeparationFt <= shortTol)
                                            throw new InvalidOperationException($"Blend '{formId}' top and bottom planes are too close ({planeSpec.SeparationFt * Tier2FtToMm:F2} mm).");

                                        XYZ originPt = new XYZ(planeSpec.OriginXFt, planeSpec.OriginYFt, planeSpec.OriginZFt);
                                        XYZ basisU = evalBlend.Plane == "yz" ? XYZ.BasisY : XYZ.BasisX;
                                        XYZ basisV = evalBlend.Plane == "xy" ? XYZ.BasisY : XYZ.BasisZ;
                                        var blendSketchPlane = SketchPlane.Create(famDoc, Plane.CreateByOriginAndBasis(originPt, basisU, basisV));

                                        // Place baseProfile strictly on bottom elevation and topProfile strictly on top elevation
                                        // (Revit 2024 throws "Unexpected internal error: code 1" when both profiles share one plane).
                                        var baseProfile = BuildRevitBlendCurveArray(evalBlend.BottomCurves, evalBlend.Plane, evalBlend.BottomMm, sillMm, shortTol);
                                        var topProfile = BuildRevitBlendCurveArray(evalBlend.TopCurves, evalBlend.Plane, evalBlend.TopMm, sillMm, shortTol);

                                        var blend = famDoc.FamilyCreate.NewBlend(!isVoid, baseProfile, topProfile, blendSketchPlane);
                                        if (blend == null)
                                            throw new InvalidOperationException($"FamilyCreate.NewBlend returned null for '{formId}'.");

                                        if (!isVoid)
                                        {
                                            if (subcatTag == "frame" && subFrame != null) blend.Subcategory = subFrame;
                                            else if (subcatTag == "panel" && subPanel != null) blend.Subcategory = subPanel;
                                            else if (subcatTag == "glass" && subGlass != null) blend.Subcategory = subGlass;

                                            if (!string.IsNullOrWhiteSpace(matParamName) && paramMap.TryGetValue(matParamName, out var matFp))
                                            {
                                                var mp = blend.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
                                                if (mp != null)
                                                    famMgr.AssociateElementParameterToFamilyParameter(mp, matFp);
                                            }
                                            else if (!string.IsNullOrWhiteSpace(fixedMatName))
                                            {
                                                var matId = ResolveOrCreateFamilyMaterial(b, famDoc, fixedMatName, key);
                                                if (matId != null && matId != ElementId.InvalidElementId)
                                                    blend.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM)?.Set(matId);
                                            }

                                            if (!string.IsNullOrWhiteSpace(visExpr))
                                            {
                                                var visFp = GetOrCreateVisibilityParam(visExpr);
                                                var ivp = blend.get_Parameter(BuiltInParameter.IS_VISIBLE_PARAM);
                                                if (ivp != null)
                                                    famMgr.AssociateElementParameterToFamilyParameter(ivp, visFp);
                                            }

                                            bool explicitHide = fd.ContainsKey("hide_in_plan_cut") && JsonCodec.GetBool(fd, "hide_in_plan_cut", false);
                                            bool hideHeadAboveCut = (isDoor || isWindow) && evalBlend.MinZMm >= 1200.0;
                                            bool hideDoorLeafOrHandle = isDoor && has2DSymbols &&
                                                (subcatTag == "panel" || (string.IsNullOrEmpty(subcatTag) && evalBlend.MinZMm >= 500.0 && evalBlend.MaxZMm <= 1500.0));

                                            if (explicitHide || hideHeadAboveCut || hideDoorLeafOrHandle)
                                            {
                                                var fev = blend.GetVisibility();
                                                fev.IsShownInPlanRCPCut = false;
                                                blend.SetVisibility(fev);
                                            }
                                        }

                                        famDoc.Regenerate();

                                        // NewExtrusion/NewBlend(isSolid: false) creates an uncut void until it is combined with its targets.
                                        var voidCut = isVoid ? CombineVoidWithTargets(famDoc, fd, blend, compiledFormsById, compiledFormMaterialKey) : null;

                                        stx.Commit();
                                        if (!isVoid)
                                        {
                                            compiledFormsById[formId] = blend;
                                            compiledFormMaterialKey[formId] = FormMaterialKey(matParamName, fixedMatName);
                                        }
                                        else
                                        {
                                            voidCut.RegisterResult(compiledFormsById);
                                            formQueue.InsertRange(formIdx + 1, SplitVoidForRemainingMaterials(fd, voidCut.RemainingGroups));
                                        }
                                        if (!fd.ContainsKey(VoidMaterialCopyKey))
                                            compiledParametricForms++;
                                        formCompiled = true;
                                    }
                                    catch (Exception ex)
                                    {
                                        stx.RollBack();
                                        foreach (var k in visParams.Keys.Where(k => !snapV.Contains(k)).ToList()) visParams.Remove(k);
                                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                        {
                                            ["source"] = "tier2_per_form_fallback",
                                            ["severity"] = "warning",
                                            ["sync_key"] = key,
                                            ["form_id"] = formId,
                                            ["message"] = $"Blend form '{formId}' in family '{famName}' failed native NewBlend ({ex.Message}); falling back to FreeFormElement."
                                        });
                                    }
                                }
                            }
                        }

                        if (!formCompiled && isVoid)
                        {
                            string reason = $"native void '{formKind}' compilation failed in family '{famName}'";
                            failedForms.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["form_id"] = formId,
                                ["kind"] = formKind,
                                ["family_key"] = key,
                                ["reason"] = reason
                            });
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "tier2_form_failed",
                                ["severity"] = "warning",
                                ["code"] = "FAMILY_FORM_FAILED",
                                ["sync_key"] = key,
                                ["form_id"] = formId,
                                ["message"] = $"Void form '{formId}' ({formKind}) in family '{famName}' ({key}) was not created: {reason}."
                            });
                        }

                        // Per-form fallback: emit single form as FreeFormElement solid so sibling forms stay 100% parametric!
                        if (!formCompiled && !isVoid)
                        {
                            if (fd.TryGetValue("fallback_mesh", out var fbMeshObj) && fbMeshObj is Dictionary<string, object> fbMesh)
                            {
                                try
                                {
                                    double zShiftMm = 0.0;
                                    if (isWindow && pBuiltInSill != null)
                                        zShiftMm = (famMgr.CurrentType?.AsDouble(pBuiltInSill) ?? (800.0 * Tier2MmToFt)) * Tier2FtToMm;

                                    var meshWrapper = new Dictionary<string, object>(StringComparer.Ordinal) { ["mesh"] = fbMesh };
                                    string resolvedMatName = ResolveFormMaterialName(fd, fbMesh, firstTypeVals, paramDefs, out string resolvedMatParam);
                                    ElementId matId = !string.IsNullOrWhiteSpace(resolvedMatName)
                                        ? ResolveOrCreateFamilyMaterial(b, famDoc, resolvedMatName, key)
                                        : ElementId.InvalidElementId;
                                    var geomObjs = GeometryConverter.BuildDirectShapeGeometry(famDoc, meshWrapper, localCtx, b.BaseDir, b.Warnings, out _, matId);
                                    int formSolidsCreated = 0;
                                    int nonSolidCount = 0;
                                    foreach (var g in geomObjs)
                                    {
                                        if (g is Solid solid && solid.Volume > 1e-9)
                                        {
                                            Solid placed = Math.Abs(zShiftMm) > 1e-3
                                                ? SolidUtils.CreateTransformed(solid, Transform.CreateTranslation(new XYZ(0, 0, zShiftMm * Tier2MmToFt)))
                                                : solid;
                                            var ffe = FreeFormElement.Create(famDoc, placed);
                                            if (ffe != null)
                                            {
                                                fallbackFreeFormIds.Add(ffe.Id.Value);
                                                var mp = ffe.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
                                                if (mp != null)
                                                {
                                                    if (!string.IsNullOrWhiteSpace(resolvedMatParam) && paramMap.TryGetValue(resolvedMatParam, out var matFp))
                                                    {
                                                        try { famMgr.AssociateElementParameterToFamilyParameter(mp, matFp); }
                                                        catch
                                                        {
                                                            if (!mp.IsReadOnly && matId != null && matId != ElementId.InvalidElementId)
                                                                mp.Set(matId);
                                                        }
                                                    }
                                                    else if (!mp.IsReadOnly && matId != null && matId != ElementId.InvalidElementId)
                                                    {
                                                        mp.Set(matId);
                                                    }
                                                }
                                                formSolidsCreated++;
                                            }
                                        }
                                        else
                                        {
                                            nonSolidCount++;
                                        }
                                    }

                                    if (formSolidsCreated > 0)
                                    {
                                        fallbackBakedForms++;
                                    }
                                    else
                                    {
                                        string reason = nonSolidCount > 0
                                            ? $"fallback_mesh produced {nonSolidCount} non-Solid mesh object(s) (cannot create FreeFormElement)"
                                            : "fallback_mesh produced zero geometry objects";
                                        failedForms.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                        {
                                            ["form_id"] = formId,
                                            ["kind"] = formKind,
                                            ["family_key"] = key,
                                            ["reason"] = reason
                                        });
                                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                        {
                                            ["source"] = "tier2_form_failed",
                                            ["severity"] = "warning",
                                            ["code"] = "FAMILY_FORM_FAILED",
                                            ["sync_key"] = key,
                                            ["form_id"] = formId,
                                            ["message"] = $"Form '{formId}' ({formKind}) in family '{famName}' ({key}) was not created: {reason}."
                                        });
                                    }
                                }
                                catch (Exception ex)
                                {
                                    failedForms.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["form_id"] = formId,
                                        ["kind"] = formKind,
                                        ["family_key"] = key,
                                        ["reason"] = ex.Message
                                    });
                                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["source"] = "tier2_form_failed",
                                        ["severity"] = "warning",
                                        ["code"] = "FAMILY_FORM_FAILED",
                                        ["sync_key"] = key,
                                        ["form_id"] = formId,
                                        ["message"] = $"Form '{formId}' ({formKind}) in family '{famName}' ({key}) failed in FreeFormElement fallback: {ex.Message}"
                                    });
                                }
                            }
                            else
                            {
                                string reason = "native compilation skipped/failed and no fallback_mesh present in IR";
                                failedForms.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["form_id"] = formId,
                                    ["kind"] = formKind,
                                    ["family_key"] = key,
                                    ["reason"] = reason
                                });
                                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["source"] = "tier2_form_failed",
                                    ["severity"] = "warning",
                                    ["code"] = "FAMILY_FORM_FAILED",
                                    ["sync_key"] = key,
                                    ["form_id"] = formId,
                                    ["message"] = $"Form '{formId}' ({formKind}) in family '{famName}' ({key}) was not created: {reason}."
                                });
                            }
                        }
                    }

                    // 1g. Compile parametric 2D SymbolicCurves (e.g. flexing Door Plan Swing, circles, dots, visibility)
                    double symShortTol = famDoc.Application.ShortCurveTolerance;
                    foreach (var sym in paramSyms)
                    {
                        var snapSx = new HashSet<string>(xPlanes.Keys, StringComparer.OrdinalIgnoreCase);
                        var snapSy = new HashSet<string>(yPlanes.Keys, StringComparer.OrdinalIgnoreCase);
                        var snapSv = new HashSet<string>(visParams.Keys, StringComparer.OrdinalIgnoreCase);
                        using (var stx = new SubTransaction(famDoc))
                        {
                            stx.Start();
                            try
                            {
                                string sType = (JsonCodec.GetString(sym, "type", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                                var visPlan = ParametricFormulaEngine.PlanSymbolVisibility(sym, paramMap.Keys);
                                if (visPlan.IsStaticallyHidden)
                                {
                                    stx.Commit();
                                    continue;
                                }

                                FamilyParameter symVisFp = null;
                                if (visPlan.HasVisibilityControl)
                                {
                                    if (!string.IsNullOrWhiteSpace(visPlan.DirectParameterName))
                                    {
                                        if (paramMap.TryGetValue(visPlan.DirectParameterName, out var directFp) &&
                                            directFp?.Definition?.GetDataType() == SpecTypeId.Boolean.YesNo)
                                        {
                                            symVisFp = directFp;
                                        }
                                        else
                                        {
                                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                            {
                                                ["source"] = "tier2_symbols_2d",
                                                ["severity"] = "warning",
                                                ["sync_key"] = key,
                                                ["message"] = $"Visibility parameter '{visPlan.DirectParameterName}' for 2D symbol ({sType}) in '{famName}' was not found as a Yes/No family parameter."
                                            });
                                        }
                                    }
                                    else if (!string.IsNullOrWhiteSpace(visPlan.FormulaExpression))
                                    {
                                        symVisFp = GetOrCreateVisibilityParam(visPlan.FormulaExpression);
                                    }
                                }

                                void BindSymbolVisibility(SymbolicCurve scCurve)
                                {
                                    if (symVisFp == null || scCurve == null) return;
                                    var ivp = scCurve.get_Parameter(BuiltInParameter.IS_VISIBLE_PARAM);
                                    if (ivp != null && famMgr.CanElementParameterBeAssociated(ivp))
                                    {
                                        famMgr.AssociateElementParameterToFamilyParameter(ivp, symVisFp);
                                    }
                                    else
                                    {
                                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                        {
                                            ["source"] = "tier2_symbols_2d",
                                            ["severity"] = "warning",
                                            ["sync_key"] = key,
                                            ["message"] = $"Could not associate IS_VISIBLE_PARAM on 2D symbol ({sType}) in '{famName}' with '{symVisFp.Definition?.Name}'."
                                        });
                                    }
                                }

                                string symSubcatName = (JsonCodec.GetString(sym, "subcategory", string.Empty) ?? string.Empty).Trim();
                                if (string.IsNullOrEmpty(symSubcatName))
                                    symSubcatName = (JsonCodec.GetString(sym, "style", string.Empty) ?? string.Empty).Trim();
                                GraphicsStyle gs = null;
                                if (!string.IsNullOrEmpty(symSubcatName) && famDoc.OwnerFamily?.FamilyCategory != null)
                                {
                                    Category famCat = famDoc.OwnerFamily.FamilyCategory;
                                    Category targetSub = null;
                                    foreach (Category sc in famCat.SubCategories)
                                    {
                                        if (string.Equals(sc.Name, symSubcatName, StringComparison.OrdinalIgnoreCase))
                                        {
                                            targetSub = sc;
                                            break;
                                        }
                                    }
                                    if (targetSub == null)
                                    {
                                        try { targetSub = famDoc.Settings.Categories.NewSubcategory(famCat, symSubcatName); }
                                        catch (Exception subEx)
                                        {
                                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                            {
                                                ["source"] = "tier2_symbols_2d",
                                                ["severity"] = "warning",
                                                ["sync_key"] = key,
                                                ["message"] = $"Could not create subcategory '{symSubcatName}' for 2D symbol in '{famName}': {subEx.Message}"
                                            });
                                        }
                                    }
                                    gs = targetSub?.GetGraphicsStyle(GraphicsStyleType.Projection);
                                }
                                if (gs == null)
                                    gs = subPlanSwing?.GetGraphicsStyle(GraphicsStyleType.Projection);

                                if (!ParametricFormulaEngine.TryPlanSymbolicCurves2DFeet(
                                        sym, symsFromParametric, b.Ctx.Units, knownNames, buildVarsMm, symShortTol,
                                        out var plannedCurvesFt, out string planErr))
                                {
                                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["source"] = "tier2_symbols_2d",
                                        ["severity"] = "warning",
                                        ["sync_key"] = key,
                                        ["message"] = $"Skipped parametric 2D symbol ({sType}) in '{famName}': {planErr}"
                                    });
                                    stx.Commit();
                                    continue;
                                }

                                if (sType == "line")
                                {
                                    bool hasExprEndpoints = symsFromParametric && sym.ContainsKey("x0") && sym.ContainsKey("y0") && sym.ContainsKey("x1") && sym.ContainsKey("y1");
                                    var pc = plannedCurvesFt[0];
                                    var p0 = new XYZ(pc.StartX, pc.StartY, 0.0);
                                    var p1 = new XYZ(pc.EndX, pc.EndY, 0.0);
                                    if (p0.DistanceTo(p1) > symShortTol)
                                    {
                                        var sc = famDoc.FamilyCreate.NewSymbolicCurve(Line.CreateBound(p0, p1), refSketchPlane);
                                        if (gs != null) sc.Subcategory = gs;
                                        BindSymbolVisibility(sc);
                                        if (hasExprEndpoints)
                                        {
                                            string x0e = ReadExprString(sym, "x0");
                                            string y0e = ReadExprString(sym, "y0");
                                            string x1e = ReadExprString(sym, "x1");
                                            string y1e = ReadExprString(sym, "y1");
                                            var rpX0 = GetOrCreateAxisPlane('x', x0e, out double x0Mm);
                                            var rpY0 = GetOrCreateAxisPlane('y', y0e, out double y0Mm);
                                            var rpX1 = GetOrCreateAxisPlane('x', x1e, out double x1Mm);
                                            var rpY1 = GetOrCreateAxisPlane('y', y1e, out double y1Mm);
                                            if (Math.Abs(x0Mm - x1Mm) < 0.2)
                                            {
                                                var al = famDoc.FamilyCreate.NewAlignment(planView, rpX0.GetReference(), sc.GeometryCurve.Reference);
                                                al.IsLocked = true;
                                                var a0 = famDoc.FamilyCreate.NewAlignment(planView, rpY0.GetReference(), sc.GeometryCurve.GetEndPointReference(0));
                                                a0.IsLocked = true;
                                                var a1 = famDoc.FamilyCreate.NewAlignment(planView, rpY1.GetReference(), sc.GeometryCurve.GetEndPointReference(1));
                                                a1.IsLocked = true;
                                            }
                                            else if (Math.Abs(y0Mm - y1Mm) < 0.2)
                                            {
                                                var al = famDoc.FamilyCreate.NewAlignment(planView, rpY0.GetReference(), sc.GeometryCurve.Reference);
                                                al.IsLocked = true;
                                                var a0 = famDoc.FamilyCreate.NewAlignment(planView, rpX0.GetReference(), sc.GeometryCurve.GetEndPointReference(0));
                                                a0.IsLocked = true;
                                                var a1 = famDoc.FamilyCreate.NewAlignment(planView, rpX1.GetReference(), sc.GeometryCurve.GetEndPointReference(1));
                                                a1.IsLocked = true;
                                            }
                                        }
                                        compiledSymbols++;
                                    }
                                }
                                else if (sType == "arc")
                                {
                                    bool canAlignQuarterArc = symsFromParametric && plannedCurvesFt.Count == 1 && sym.ContainsKey("cx") && sym.ContainsKey("cy") && sym.ContainsKey("radius");
                                    double a0Deg = 0.0;
                                    double a1Deg = 90.0;
                                    if (canAlignQuarterArc)
                                    {
                                        string a0e = sym.ContainsKey("start_deg") ? ReadExprString(sym, "start_deg") : "0";
                                        string a1e = sym.ContainsKey("end_deg") ? ReadExprString(sym, "end_deg") : "90";
                                        a0Deg = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(a0e, knownNames), buildVarsMm);
                                        a1Deg = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(a1e, knownNames), buildVarsMm);
                                    }

                                    int emittedArcs = 0;
                                    foreach (var pc in plannedCurvesFt)
                                    {
                                        var pStart = new XYZ(pc.StartX, pc.StartY, 0.0);
                                        var pEnd   = new XYZ(pc.EndX, pc.EndY, 0.0);
                                        var pMid   = new XYZ(pc.MidX, pc.MidY, 0.0);
                                        if (pStart.DistanceTo(pEnd) <= symShortTol || pStart.DistanceTo(pMid) <= symShortTol)
                                            continue;
                                        var sc = famDoc.FamilyCreate.NewSymbolicCurve(Arc.Create(pStart, pEnd, pMid), refSketchPlane);
                                        if (gs != null) sc.Subcategory = gs;
                                        BindSymbolVisibility(sc);
                                        emittedArcs++;

                                        if (canAlignQuarterArc &&
                                            Math.Abs(Math.Abs(a1Deg - a0Deg) - 90.0) < 0.5 &&
                                            Math.Abs(a0Deg % 90.0) < 0.5 && Math.Abs(a1Deg % 90.0) < 0.5)
                                        {
                                            string cxe = ReadExprString(sym, "cx");
                                            string cye = ReadExprString(sym, "cy");
                                            string re = ReadExprString(sym, "radius");
                                            double a0Rad = a0Deg * Math.PI / 180.0;
                                            double a1Rad = a1Deg * Math.PI / 180.0;
                                            string sxExpr = Math.Abs(Math.Cos(a0Rad)) > 0.5 ? $"({cxe}) + ({(Math.Cos(a0Rad) > 0 ? "" : "-")}{re})" : cxe;
                                            string syExpr = Math.Abs(Math.Sin(a0Rad)) > 0.5 ? $"({cye}) + ({(Math.Sin(a0Rad) > 0 ? "" : "-")}{re})" : cye;
                                            string exExpr = Math.Abs(Math.Cos(a1Rad)) > 0.5 ? $"({cxe}) + ({(Math.Cos(a1Rad) > 0 ? "" : "-")}{re})" : cxe;
                                            string eyExpr = Math.Abs(Math.Sin(a1Rad)) > 0.5 ? $"({cye}) + ({(Math.Sin(a1Rad) > 0 ? "" : "-")}{re})" : cye;

                                            var rpSx = GetOrCreateAxisPlane('x', sxExpr, out _);
                                            var rpSy = GetOrCreateAxisPlane('y', syExpr, out _);
                                            var rpEx = GetOrCreateAxisPlane('x', exExpr, out _);
                                            var rpEy = GetOrCreateAxisPlane('y', eyExpr, out _);

                                            famDoc.FamilyCreate.NewAlignment(planView, rpSx.GetReference(), sc.GeometryCurve.GetEndPointReference(0)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpSy.GetReference(), sc.GeometryCurve.GetEndPointReference(0)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpEx.GetReference(), sc.GeometryCurve.GetEndPointReference(1)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpEy.GetReference(), sc.GeometryCurve.GetEndPointReference(1)).IsLocked = true;
                                        }
                                    }
                                    if (emittedArcs > 0)
                                        compiledSymbols++;
                                }
                                else if (sType == "circle" || sType == "dot")
                                {
                                    var createdHalfArcs = new List<SymbolicCurve>(plannedCurvesFt.Count);
                                    foreach (var pc in plannedCurvesFt)
                                    {
                                        var pStart = new XYZ(pc.StartX, pc.StartY, 0.0);
                                        var pEnd   = new XYZ(pc.EndX, pc.EndY, 0.0);
                                        var pMid   = new XYZ(pc.MidX, pc.MidY, 0.0);
                                        if (pStart.DistanceTo(pEnd) <= symShortTol || pStart.DistanceTo(pMid) <= symShortTol)
                                            continue;
                                        var sc = famDoc.FamilyCreate.NewSymbolicCurve(Arc.Create(pStart, pEnd, pMid), refSketchPlane);
                                        if (gs != null) sc.Subcategory = gs;
                                        BindSymbolVisibility(sc);
                                        createdHalfArcs.Add(sc);
                                    }

                                    // Optional parametric diameter alignment for circles/dots with expression center + radius
                                    if (symsFromParametric && createdHalfArcs.Count == 2 &&
                                        (sym.ContainsKey("cx") || sym.ContainsKey("x")) &&
                                        (sym.ContainsKey("cy") || sym.ContainsKey("y")))
                                    {
                                        string cxe = sym.ContainsKey("cx") ? ReadExprString(sym, "cx") : ReadExprString(sym, "x");
                                        string cye = sym.ContainsKey("cy") ? ReadExprString(sym, "cy") : ReadExprString(sym, "y");
                                        string re = sym.ContainsKey("radius")
                                            ? ReadExprString(sym, "radius")
                                            : ParametricFormulaEngine.FormatScalarLiteral(ParametricFormulaEngine.DefaultDotSymbolRadiusMm);
                                        try
                                        {
                                            var rpSymRight = GetOrCreateAxisPlane('x', $"({cxe}) + ({re})", out _);
                                            var rpSymLeft  = GetOrCreateAxisPlane('x', $"({cxe}) - ({re})", out _);
                                            var rpSymCy    = GetOrCreateAxisPlane('y', cye, out _);

                                            famDoc.FamilyCreate.NewAlignment(planView, rpSymRight.GetReference(), createdHalfArcs[0].GeometryCurve.GetEndPointReference(0)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpSymCy.GetReference(), createdHalfArcs[0].GeometryCurve.GetEndPointReference(0)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpSymLeft.GetReference(), createdHalfArcs[0].GeometryCurve.GetEndPointReference(1)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpSymCy.GetReference(), createdHalfArcs[0].GeometryCurve.GetEndPointReference(1)).IsLocked = true;

                                            famDoc.FamilyCreate.NewAlignment(planView, rpSymLeft.GetReference(), createdHalfArcs[1].GeometryCurve.GetEndPointReference(0)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpSymCy.GetReference(), createdHalfArcs[1].GeometryCurve.GetEndPointReference(0)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpSymRight.GetReference(), createdHalfArcs[1].GeometryCurve.GetEndPointReference(1)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpSymCy.GetReference(), createdHalfArcs[1].GeometryCurve.GetEndPointReference(1)).IsLocked = true;
                                        }
                                        catch (Exception alignEx)
                                        {
                                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                            {
                                                ["source"] = "tier2_symbols_2d",
                                                ["severity"] = "warning",
                                                ["sync_key"] = key,
                                                ["message"] = $"Could not parametrically align 2D {sType} symbol in '{famName}' (curves preserved): {alignEx.Message}"
                                            });
                                        }
                                    }

                                    if (createdHalfArcs.Count > 0)
                                        compiledSymbols++;
                                }
                                stx.Commit();
                            }
                            catch (Exception ex)
                            {
                                stx.RollBack();
                                foreach (var k in xPlanes.Keys.Where(k => !snapSx.Contains(k)).ToList()) xPlanes.Remove(k);
                                foreach (var k in yPlanes.Keys.Where(k => !snapSy.Contains(k)).ToList()) yPlanes.Remove(k);
                                foreach (var k in visParams.Keys.Where(k => !snapSv.Contains(k)).ToList()) visParams.Remove(k);
                                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["source"] = "tier2_symbols_2d",
                                    ["severity"] = "warning",
                                    ["sync_key"] = key,
                                    ["message"] = $"Skipped parametric 2D symbol in '{famName}': {ex.Message}"
                                });
                            }
                        }
                    }

                    if (isCurtainPanel)
                        AddFlipControls(famDoc, planView, buildVarsMm);

                    // 1g-bis. Compile nested & shared child family instances with formula-driven helper parameters & <Family Type...> selectors
                    compiledNested = CompileNestedInstancesInFamily(
                        b, famDoc, famMgr, def, key, famName, compiledRfaPathsByKey,
                        paramMap, revitNameMap, paramIsLength, instanceParamNames, buildVarsMm, knownNames,
                        GetOrCreateVisibilityParam, EnsureWallThicknessReportingParam, ref helperSeq);

                    // 1g-ter. Compile native Pipe / Electrical / Duct MEP Connectors inside this loadable family
                    compiledConnectors = CompileFamilyConnectors(b, famDoc, def, key, famName, knownNames, buildVarsMm);

                    // 1h. Create all remaining FamilyTypes and apply their parameter overrides
                    foreach (var td in typeDefs)
                    {
                        string tName = JsonCodec.GetString(td, "name")?.Trim();
                        if (string.IsNullOrEmpty(tName)) continue;
                        if (string.Equals(tName, firstTypeName, StringComparison.OrdinalIgnoreCase)) continue;

                        FamilyType ft = null;
                        foreach (FamilyType existingFt in famMgr.Types)
                            if (string.Equals(existingFt.Name, tName, StringComparison.OrdinalIgnoreCase)) { ft = existingFt; break; }
                        if (ft == null)
                            ft = famMgr.NewType(tName);
                        famMgr.CurrentType = ft;

                        ApplyTypeValuesToFamilyManager(b, famDoc, famMgr, paramDefs, paramMap, JsonCodec.GetObject(td, "values"), key);
                    }

                    // Restore current type to firstTypeName
                    foreach (FamilyType ft in famMgr.Types)
                        if (string.Equals(ft.Name, firstTypeName, StringComparison.OrdinalIgnoreCase)) { famMgr.CurrentType = ft; break; }

                    if (compiledParametricForms == 0 && fallbackBakedForms == 0 && compiledNested == 0 && compiledConnectors == 0)
                    {
                        ftx.RollBack();
                        report["reason"] = "empty_family_zero_solids";
                        if (failedForms.Count > 0)
                            report["failed_forms"] = failedForms;
                        return null;
                    }

                    famDoc.Regenerate();

                    // Post-build audit: verify actual solid count, volume, and materials against IR
                    var (actSolids, actVolM3, actMatSolids) = MeasureFamilySolidsAndMaterials(famDoc, famMgr, templateFormIds);
                    // The meshes hold the parameter defaults, so the volume compares only when the first type has those sizes too.
                    bool firstTypeIsDefault = firstTypeVals == null || firstTypeVals.All(kv =>
                        !TryExtractNumericMm(kv.Value, out double typeMm)
                        || !defaultVarsMm.TryGetValue(kv.Key, out double defaultMm)
                        || Math.Abs(typeMm - defaultMm) < 0.5);
                    string firstTypeKey = JsonCodec.GetString(firstTypeDef, "key")?.Trim();
                    double? expVolM3 = ComputeExpectedFamilyVolumeM3(
                        def,
                        formDefs,
                        firstTypeKey,
                        firstTypeName,
                        firstTypeIsDefault,
                        expectedSolidForms,
                        expectedVolMeshCount,
                        expectedFallbackVolM3);
                    var (isEmptyErr, auditWarns) = EvaluateCompiledFamilyAudit(
                        key,
                        expectedSolidForms,
                        actSolids,
                        expVolM3,
                        actVolM3,
                        expectedMaterializedForms,
                        actMatSolids,
                        compiledNested,
                        compiledConnectors);
                    if (isEmptyErr)
                    {
                        ftx.RollBack();
                        report["reason"] = "empty_family_zero_solids";
                        if (failedForms.Count > 0)
                            report["failed_forms"] = failedForms;
                        return null;
                    }
                    foreach (var aw in auditWarns)
                    {
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "family_build_audit",
                            ["severity"] = "warning",
                            ["code"] = "FAMILY_BUILD_AUDIT_MISMATCH",
                            ["sync_key"] = key,
                            ["message"] = aw
                        });
                    }
                    if (failedForms.Count > 0)
                        report["failed_forms"] = failedForms;
                    report["audit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["expected_solids"] = expectedSolidForms,
                        ["actual_solids"] = actSolids,
                        ["actual_volume_m3"] = Math.Round(actVolM3, 6),
                        ["expected_materialized"] = expectedMaterializedForms,
                        ["actual_materialized"] = actMatSolids
                    };
                    var buildStatus = ftx.Commit();
                    if (buildStatus != TransactionStatus.Committed || buildPrep.CapturedErrors.Count > 0)
                    {
                        report["reason"] = "build_transaction_failed";
                        report["errors"] = buildPrep.CapturedErrors;
                        return null;
                    }
                }

                // ------------------------------------------------------------------
                // Transaction 2: STRICT FLEX GATE (every FamilyType + wall widths 120/250/400 mm)
                // ------------------------------------------------------------------
                var flexDetails = new List<object>();
                foreach (var td in typeDefs)
                {
                    string tName = JsonCodec.GetString(td, "name")?.Trim();
                    if (string.IsNullOrEmpty(tName)) continue;

                    var flexPrep = new BimmuxFailuresPreprocessor(autoResolveErrors: false);
                    using (var ftx = new Transaction(famDoc, "bimmux: flex gate " + tName))
                    {
                        var fopts = ftx.GetFailureHandlingOptions();
                        fopts.SetFailuresPreprocessor(flexPrep);
                        fopts.SetClearAfterRollback(true);
                        ftx.SetFailureHandlingOptions(fopts);
                        ftx.Start();

                        var targetFt = famMgr.Types.Cast<FamilyType>().FirstOrDefault(t => string.Equals(t.Name, tName, StringComparison.OrdinalIgnoreCase));
                        if (targetFt == null)
                        {
                            report["reason"] = $"flex_missing_type:{tName}";
                            return null;
                        }
                        famMgr.CurrentType = targetFt;
                        famDoc.Regenerate();

                        // Measure all compiled solid GenericForm bounds (Extrusion, Blend, Sweep, Revolution, SweptBlend)
                        // vs AST-evaluated expectation (excluding template forms and voids)
                        var expectedVars = new Dictionary<string, double>(defaultVarsMm, StringComparer.OrdinalIgnoreCase);
                        var tv = JsonCodec.GetObject(td, "values");
                        if (tv != null)
                        {
                            foreach (var kv in tv)
                                if (TryExtractNumericMm(kv.Value, out double mm)) expectedVars[kv.Key] = mm;
                        }
                        if (dummyWall != null)
                            expectedVars["Wall Thickness"] = dummyWall.Width * Tier2FtToMm;

                        ComputeExpectedFormSpanMm(formDefs, expectedVars, out double? expSpanX, out double? expSpanY, out double? expSpanZ);

                        var flexGeomOpt = new Options
                        {
                            ComputeReferences = false,
                            IncludeNonVisibleObjects = false,
                            DetailLevel = ViewDetailLevel.Fine
                        };
                        var measuredForms = new List<MeasuredFormBboxRecord>();
                        foreach (var gf in new FilteredElementCollector(famDoc).OfClass(typeof(GenericForm)).Cast<GenericForm>())
                        {
                            bool isTemplate = templateFormIds.Contains(gf.Id.Value);
                            if (!gf.IsSolid || isTemplate)
                            {
                                measuredForms.Add(new MeasuredFormBboxRecord(
                                    gf.Id.Value, gf.GetType().Name, gf.IsSolid, isTemplate,
                                    hasBoundingBox: false, 0, 0, 0, 0, 0, 0));
                                continue;
                            }

                            var bb = TryGetGenericFormBoundingBox(gf, flexGeomOpt);
                            if (bb != null)
                            {
                                measuredForms.Add(new MeasuredFormBboxRecord(
                                    gf.Id.Value, gf.GetType().Name, isSolid: true, isTemplate: false,
                                    hasBoundingBox: true,
                                    bb.Min.X, bb.Max.X, bb.Min.Y, bb.Max.Y, bb.Min.Z, bb.Max.Z));
                            }
                            else
                            {
                                measuredForms.Add(new MeasuredFormBboxRecord(
                                    gf.Id.Value, gf.GetType().Name, isSolid: true, isTemplate: false,
                                    hasBoundingBox: false, 0, 0, 0, 0, 0, 0));
                            }
                        }

                        var flexCheck = EvaluateFlexGateBbox(
                            tName,
                            compiledParametricForms,
                            measuredForms,
                            expSpanX,
                            expSpanY,
                            expSpanZ,
                            flexTolMm);

                        var st = ftx.Commit();
                        if (st != TransactionStatus.Committed || flexPrep.CapturedErrors.Count > 0)
                        {
                            report["reason"] = $"flex_failed_type:{tName}";
                            report["errors"] = flexPrep.CapturedErrors;
                            return null;
                        }

                        if (!flexCheck.Passed)
                        {
                            report["reason"] = flexCheck.FailureReason;
                            return null;
                        }

                        flexDetails.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["type"] = tName,
                            ["span_x_mm"] = flexCheck.ActualSpanXMm,
                            ["span_y_mm"] = flexCheck.ActualSpanYMm,
                            ["span_z_mm"] = flexCheck.ActualSpanZMm,
                            ["ok"] = true
                        });
                    }
                }

                // Wall thickness flex gate (120 / 250 / 400 mm) for wall-hosted Doors & Windows
                if (isWallOpening && dummyWall != null)
                {
                    var wtPrep = new BimmuxFailuresPreprocessor(autoResolveErrors: false);
                    using (var ftx = new Transaction(famDoc, "bimmux: flex wall thicknesses"))
                    {
                        var fopts = ftx.GetFailureHandlingOptions();
                        fopts.SetFailuresPreprocessor(wtPrep);
                        fopts.SetClearAfterRollback(true);
                        ftx.SetFailureHandlingOptions(fopts);
                        ftx.Start();

                        var wt = famDoc.GetElement(dummyWall.GetTypeId()) as WallType;
                        if (wt != null && wt.GetCompoundStructure() != null)
                        {
                            var origCs = wt.GetCompoundStructure();
                            foreach (double testWallMm in new[] { 120.0, 250.0, 400.0 })
                            {
                                var cs = wt.GetCompoundStructure();
                                cs.SetLayerWidth(0, testWallMm * Tier2MmToFt);
                                wt.SetCompoundStructure(cs);
                                famDoc.Regenerate();
                            }
                            wt.SetCompoundStructure(origCs);
                            famDoc.Regenerate();
                        }

                        var st = ftx.Commit();
                        if (st != TransactionStatus.Committed || wtPrep.CapturedErrors.Count > 0)
                        {
                            report["reason"] = "flex_wall_thickness_failed";
                            report["errors"] = wtPrep.CapturedErrors;
                            return null;
                        }
                    }
                }

                // Restore initial default type before saving
                using (var ftx = new Transaction(famDoc, "bimmux: restore default type"))
                {
                    ftx.Start();
                    string firstName = JsonCodec.GetString(firstTypeDef, "name")?.Trim();
                    foreach (FamilyType ft in famMgr.Types)
                    {
                        if (string.Equals(ft.Name, firstName, StringComparison.OrdinalIgnoreCase))
                        {
                            famMgr.CurrentType = ft;
                            break;
                        }
                    }
                    famDoc.Regenerate();
                    ftx.Commit();
                }

                famDoc.SaveAs(cachePath, new SaveAsOptions { OverwriteExistingFile = true });
                didSaveAs = true;

                report["passed"] = true;
                report["compiled_forms"] = compiledParametricForms;
                report["fallback_forms"] = fallbackBakedForms;
                report["compiled_symbols"] = compiledSymbols;
                report["compiled_nested"] = compiledNested;
                report["compiled_connectors"] = compiledConnectors;
                report["flex_types"] = flexDetails;
                return cachePath;
            }
            catch (Exception ex)
            {
                report["reason"] = "exception:" + ex.Message;
                return null;
            }
            finally
            {
                CloseFamilyDocumentSafe(famDoc, didSaveAs, tempRftCopy);
            }
        }

        /// <summary>
        /// Pure-managed material resolver for parametric forms and their FreeFormElement fallbacks.
        /// Checks: (1) form.material, (2) form.material_param (resolving value from typeValues or paramDefs default),
        /// (3) fallbackMesh.material.
        /// </summary>
        internal static string ResolveFormMaterialName(
            Dictionary<string, object> formDef,
            Dictionary<string, object> fallbackMesh,
            Dictionary<string, object> typeValues,
            List<Dictionary<string, object>> paramDefs,
            out string matParamName)
        {
            matParamName = null;
            if (formDef != null)
            {
                string fixedMat = JsonCodec.GetString(formDef, "material");
                if (!string.IsNullOrWhiteSpace(fixedMat))
                    return fixedMat.Trim();

                string mp = JsonCodec.GetString(formDef, "material_param");
                if (!string.IsNullOrWhiteSpace(mp))
                {
                    matParamName = mp.Trim();
                    if (typeValues != null && typeValues.TryGetValue(matParamName, out var tv) && tv != null)
                    {
                        string s = tv is Dictionary<string, object> vd ? JsonCodec.GetString(vd, "value") : Convert.ToString(tv);
                        if (!string.IsNullOrWhiteSpace(s))
                            return s.Trim();
                    }
                    if (paramDefs != null)
                    {
                        foreach (var pd in paramDefs)
                        {
                            if (string.Equals(JsonCodec.GetString(pd, "name")?.Trim(), matParamName, StringComparison.OrdinalIgnoreCase) &&
                                pd.TryGetValue("default", out var dv) && dv != null)
                            {
                                string s = dv is Dictionary<string, object> vd ? JsonCodec.GetString(vd, "value") : Convert.ToString(dv);
                                if (!string.IsNullOrWhiteSpace(s))
                                    return s.Trim();
                            }
                        }
                    }
                }
            }

            if (fallbackMesh != null)
            {
                string meshMat = JsonCodec.GetString(fallbackMesh, "material");
                if (!string.IsNullOrWhiteSpace(meshMat))
                    return meshMat.Trim();
            }

            return null;
        }

        /// <summary>
        /// Pure-managed signed volume calculator (in m^3) for an IR triangulated mesh (<c>{vertices, faces}</c>).
        /// </summary>
        internal static double ComputeMeshVolumeM3(Dictionary<string, object> meshObj, double unitToM = 0.001)
        {
            if (meshObj == null)
                return 0.0;
            if (!meshObj.TryGetValue("vertices", out var vObj) || !(vObj is IList<object> verts) || verts.Count < 4)
                return 0.0;
            if (!meshObj.TryGetValue("faces", out var fObj) || !(fObj is IList<object> faces) || faces.Count < 4)
                return 0.0;

            var pts = new (double X, double Y, double Z)[verts.Count];
            for (int i = 0; i < verts.Count; i++)
            {
                if (!(verts[i] is IList<object> p) || p.Count < 3)
                    return 0.0;
                pts[i] = (
                    Convert.ToDouble(p[0], CultureInfo.InvariantCulture) * unitToM,
                    Convert.ToDouble(p[1], CultureInfo.InvariantCulture) * unitToM,
                    Convert.ToDouble(p[2], CultureInfo.InvariantCulture) * unitToM);
            }

            double vol6 = 0.0;
            foreach (var rawF in faces)
            {
                if (!(rawF is IList<object> f) || f.Count < 3)
                    continue;
                int i0 = Convert.ToInt32(f[0], CultureInfo.InvariantCulture);
                for (int k = 1; k + 1 < f.Count; k++)
                {
                    int i1 = Convert.ToInt32(f[k], CultureInfo.InvariantCulture);
                    int i2 = Convert.ToInt32(f[k + 1], CultureInfo.InvariantCulture);
                    if (i0 < 0 || i1 < 0 || i2 < 0 || i0 >= pts.Length || i1 >= pts.Length || i2 >= pts.Length)
                        continue;
                    var a = pts[i0];
                    var b = pts[i1];
                    var c = pts[i2];
                    vol6 += a.X * (b.Y * c.Z - b.Z * c.Y)
                          + a.Y * (b.Z * c.X - b.X * c.Z)
                          + a.Z * (b.X * c.Y - b.Y * c.X);
                }
            }
            return Math.Abs(vol6) / 6.0;
        }

        /// <summary>
        /// Pure-managed post-build family audit verifying solid count, volume, and materials against IR.
        /// Empty families (0 solids when geometry was expected, with no nested families/connectors) are flagged as build errors.
        /// </summary>
        internal static (bool IsEmptyError, List<string> Warnings) EvaluateCompiledFamilyAudit(
            string familyKey,
            int expectedSolidForms,
            int actualSolidCount,
            double? expectedVolumeM3,
            double actualVolumeM3,
            int expectedMaterializedForms,
            int actualMaterializedSolids,
            int compiledNested,
            int compiledConnectors)
        {
            var warnings = new List<string>();
            bool isEmptyError = (expectedSolidForms > 0 && actualSolidCount == 0 && compiledNested == 0)
                || (actualSolidCount == 0 && compiledNested == 0 && compiledConnectors == 0);

            if (isEmptyError)
                return (true, warnings);

            if (expectedSolidForms > 0 && actualSolidCount < expectedSolidForms)
            {
                warnings.Add($"Family '{familyKey}' compiled {actualSolidCount}/{expectedSolidForms} expected solid form(s).");
            }

            if (expectedVolumeM3.HasValue && expectedVolumeM3.Value > 1e-4)
            {
                double diff = Math.Abs(actualVolumeM3 - expectedVolumeM3.Value);
                double rel = diff / expectedVolumeM3.Value;
                if (rel > 0.15 && diff > 1e-4)
                {
                    warnings.Add($"Family '{familyKey}' volume mismatch: actual={actualVolumeM3:F4} m3 vs expected={expectedVolumeM3.Value:F4} m3 ({rel * 100.0:F1}% diff).");
                }
            }

            if (expectedMaterializedForms > 0 && actualMaterializedSolids < expectedMaterializedForms)
            {
                warnings.Add($"Family '{familyKey}' material assignment mismatch: {actualMaterializedSolids}/{expectedMaterializedForms} solid(s) have a material assigned.");
            }

            return (false, warnings);
        }

        /// <summary>
        /// Initial <c>NewExtrusion</c> end offset. Revit rejects a zero end, so a form whose top lies on the
        /// sketch plane (e.g. z = -20..0) starts with its own depth; Start/EndOffset are then set to the exact values.
        /// </summary>
        internal static double ComputeInitialExtrusionEndFt(double startFt, double endFt, double shortTolFt)
        {
            return Math.Abs(endFt) > shortTolFt ? endFt : (endFt - startFt);
        }

        internal sealed class MeasuredCombinationRecord
        {
            public long Id { get; set; }
            public double VolumeFt3 { get; set; }
            public bool HasMaterial { get; set; }
            public List<long> MemberIds { get; set; } = new List<long>();
        }

        internal sealed class MeasuredFormRecord
        {
            public long Id { get; set; }
            public bool IsSolid { get; set; }
            public bool IsTemplate { get; set; }
            public double VolumeFt3 { get; set; }
            public bool HasMaterial { get; set; }
        }

        /// <summary>
        /// Pure-managed aggregation for <see cref="MeasureFamilySolidsAndMaterials"/> (ARC-134).
        /// Counts top-level <c>GeomCombination</c> volume once, traverses nested combinations without double-counting,
        /// and skips any <c>GenericForm</c> that is already a member of a combination.
        /// </summary>
        internal static (int SolidCount, double VolumeM3, int MaterializedCount) AggregateFamilySolidsAndMaterials(
            IReadOnlyList<MeasuredCombinationRecord> combinations,
            IReadOnlyList<MeasuredFormRecord> genericForms,
            IReadOnlyList<MeasuredFormRecord> freeForms)
        {
            const double CuFtToM3 = 0.028316846592;
            int count = 0;
            double volFt3 = 0.0;
            int matCount = 0;

            var combById = new Dictionary<long, MeasuredCombinationRecord>();
            var memberOfAnyCombination = new HashSet<long>();
            if (combinations != null)
            {
                foreach (var c in combinations)
                {
                    if (c == null) continue;
                    combById[c.Id] = c;
                    if (c.MemberIds != null)
                    {
                        foreach (var mid in c.MemberIds)
                            memberOfAnyCombination.Add(mid);
                    }
                }
            }

            var solidFormById = new Dictionary<long, MeasuredFormRecord>();
            if (genericForms != null)
            {
                foreach (var f in genericForms)
                {
                    if (f != null && f.IsSolid && !f.IsTemplate)
                        solidFormById[f.Id] = f;
                }
            }

            var countedFormIds = new HashSet<long>();

            void CollectCombinationSolidMembers(MeasuredCombinationRecord comb, HashSet<long> visitedCombs, List<MeasuredFormRecord> foundSolids)
            {
                if (comb == null || !visitedCombs.Add(comb.Id) || comb.MemberIds == null)
                    return;
                foreach (var mid in comb.MemberIds)
                {
                    if (combById.TryGetValue(mid, out var nestedComb))
                        CollectCombinationSolidMembers(nestedComb, visitedCombs, foundSolids);
                    else if (solidFormById.TryGetValue(mid, out var solidForm))
                        foundSolids.Add(solidForm);
                }
            }

            if (combinations != null)
            {
                foreach (var c in combinations)
                {
                    if (c == null || memberOfAnyCombination.Contains(c.Id))
                        continue; // Nested inside an outer GeomCombination; counted at the top level only.

                    if (c.VolumeFt3 > 1e-9)
                        volFt3 += c.VolumeFt3;

                    var memberSolids = new List<MeasuredFormRecord>();
                    CollectCombinationSolidMembers(c, new HashSet<long>(), memberSolids);

                    int addedHere = 0;
                    foreach (var sf in memberSolids)
                    {
                        if (countedFormIds.Add(sf.Id))
                        {
                            count++;
                            addedHere++;
                            if (sf.HasMaterial || c.HasMaterial)
                                matCount++;
                        }
                    }

                    if (addedHere == 0 && c.VolumeFt3 > 1e-9)
                    {
                        count++;
                        if (c.HasMaterial)
                            matCount++;
                    }
                }
            }

            if (genericForms != null)
            {
                foreach (var f in genericForms)
                {
                    if (f == null || !f.IsSolid || f.IsTemplate)
                        continue;
                    if (memberOfAnyCombination.Contains(f.Id) || countedFormIds.Contains(f.Id))
                        continue;
                    count++;
                    if (f.VolumeFt3 > 1e-9)
                        volFt3 += f.VolumeFt3;
                    if (f.HasMaterial)
                        matCount++;
                }
            }

            if (freeForms != null)
            {
                foreach (var ffe in freeForms)
                {
                    if (ffe == null) continue;
                    count++;
                    if (ffe.VolumeFt3 > 1e-9)
                        volFt3 += ffe.VolumeFt3;
                    if (ffe.HasMaterial)
                        matCount++;
                }
            }

            return (count, volFt3 * CuFtToM3, matCount);
        }

        private static bool TryComputeMeshAabbM(
            Dictionary<string, object> meshObj,
            double unitToM,
            out (double MinX, double MinY, double MinZ, double MaxX, double MaxY, double MaxZ) aabb)
        {
            aabb = default;
            if (meshObj == null || !meshObj.TryGetValue("vertices", out var vObj) || !(vObj is IList<object> verts) || verts.Count == 0)
                return false;
            double mnX = double.MaxValue, mnY = double.MaxValue, mnZ = double.MaxValue;
            double mxX = double.MinValue, mxY = double.MinValue, mxZ = double.MinValue;
            int valid = 0;
            for (int i = 0; i < verts.Count; i++)
            {
                if (!(verts[i] is IList<object> p) || p.Count < 3)
                    continue;
                double x = Convert.ToDouble(p[0], CultureInfo.InvariantCulture) * unitToM;
                double y = Convert.ToDouble(p[1], CultureInfo.InvariantCulture) * unitToM;
                double z = Convert.ToDouble(p[2], CultureInfo.InvariantCulture) * unitToM;
                if (x < mnX) mnX = x; if (x > mxX) mxX = x;
                if (y < mnY) mnY = y; if (y > mxY) mxY = y;
                if (z < mnZ) mnZ = z; if (z > mxZ) mxZ = z;
                valid++;
            }
            if (valid == 0)
                return false;
            aabb = (mnX, mnY, mnZ, mxX, mxY, mxZ);
            return true;
        }

        private static double ComputeAabbOverlapVolumeM3(
            (double MinX, double MinY, double MinZ, double MaxX, double MaxY, double MaxZ) a,
            (double MinX, double MinY, double MinZ, double MaxX, double MaxY, double MaxZ) b)
        {
            double dx = Math.Min(a.MaxX, b.MaxX) - Math.Max(a.MinX, b.MinX);
            double dy = Math.Min(a.MaxY, b.MaxY) - Math.Max(a.MinY, b.MinY);
            double dz = Math.Min(a.MaxZ, b.MaxZ) - Math.Max(a.MinZ, b.MinZ);
            if (dx <= 1e-6 || dy <= 1e-6 || dz <= 1e-6)
                return 0.0;
            return dx * dy * dz;
        }

        private static double TryComputeBakedEntryVolumeM3(object entryVal)
        {
            double total = 0.0;
            if (entryVal is Dictionary<string, object> singleObj)
            {
                if (singleObj.TryGetValue("mesh", out var mObj) && mObj is Dictionary<string, object> mDict)
                    total += ComputeMeshVolumeM3(mDict, 0.001);
            }
            else if (entryVal is IList<object> listObj)
            {
                foreach (var item in listObj.OfType<Dictionary<string, object>>())
                {
                    if (item.TryGetValue("mesh", out var mObj) && mObj is Dictionary<string, object> mDict)
                        total += ComputeMeshVolumeM3(mDict, 0.001);
                }
            }
            return total;
        }

        /// <summary>
        /// Pure-managed expected volume calculation for post-build Tier-2 family audit (ARC-134).
        /// Accounts for void cuts: prefers the exact boolean-cut <c>baked</c> mesh volume when available
        /// for the active first type, and otherwise subtracts void cut overlap from uncut solid fallback meshes.
        /// </summary>
        internal static double? ComputeExpectedFamilyVolumeM3(
            Dictionary<string, object> def,
            List<Dictionary<string, object>> formDefs,
            string firstTypeKey,
            string firstTypeName,
            bool firstTypeIsDefault,
            int expectedSolidForms,
            int expectedVolMeshCount,
            double expectedFallbackVolM3)
        {
            bool hasVoids = formDefs != null && formDefs.Any(f => JsonCodec.GetBool(f, "is_void", false));

            // 1. Prefer exact net volume from def["baked"] when available for the active first type.
            var bakedMap = JsonCodec.GetObject(def, "baked");
            if (bakedMap != null && bakedMap.Count > 0)
            {
                object matchedEntry = null;
                if (!string.IsNullOrWhiteSpace(firstTypeKey) && bakedMap.TryGetValue(firstTypeKey, out var eKey))
                    matchedEntry = eKey;
                else if (!string.IsNullOrWhiteSpace(firstTypeName) && bakedMap.TryGetValue(firstTypeName, out var eName))
                    matchedEntry = eName;
                else if (firstTypeIsDefault && bakedMap.TryGetValue("default", out var eDef))
                    matchedEntry = eDef;
                else if (firstTypeIsDefault && bakedMap.Count == 1)
                    matchedEntry = bakedMap.Values.First();

                if (matchedEntry != null)
                {
                    double bakedVol = TryComputeBakedEntryVolumeM3(matchedEntry);
                    if (bakedVol > 1e-9 && (hasVoids || expectedVolMeshCount == 0 || !firstTypeIsDefault))
                        return bakedVol;
                }
            }

            if (!firstTypeIsDefault || expectedVolMeshCount == 0 || expectedVolMeshCount != expectedSolidForms)
                return null;

            if (!hasVoids)
                return expectedFallbackVolM3;

            // 2. Fallback when no baked net mesh exists: subtract void cuts from uncut solid fallback meshes.
            var solidInfos = new Dictionary<string, (double VolM3, (double MinX, double MinY, double MinZ, double MaxX, double MaxY, double MaxZ) Aabb, bool HasAabb)>(StringComparer.OrdinalIgnoreCase);
            var solidOrder = new List<string>();
            int seq = 0;

            foreach (var fd in formDefs)
            {
                if (fd == null || fd.ContainsKey(VoidMaterialCopyKey))
                    continue;
                string formId = JsonCodec.GetString(fd, "id");
                if (string.IsNullOrWhiteSpace(formId))
                    formId = $"_form_{seq}";
                seq++;

                bool isVoid = JsonCodec.GetBool(fd, "is_void", false);
                var fbMesh = fd.TryGetValue("fallback_mesh", out var fbm) ? fbm as Dictionary<string, object> : null;
                if (!isVoid)
                {
                    double mv = ComputeMeshVolumeM3(fbMesh, 0.001);
                    bool hasBb = TryComputeMeshAabbM(fbMesh, 0.001, out var bb);
                    solidInfos[formId] = (mv, bb, hasBb);
                    solidOrder.Add(formId);
                }
                else
                {
                    if (fbMesh == null)
                        return null; // Cannot determine void cut volume without baked mesh or void mesh.
                    double voidVol = ComputeMeshVolumeM3(fbMesh, 0.001);
                    if (voidVol <= 1e-9 || !TryComputeMeshAabbM(fbMesh, 0.001, out var voidBb))
                        continue;

                    var targetIds = new List<string>();
                    if (fd.TryGetValue("cuts_form_ids", out var cutsObj) && cutsObj is IList<object> cuts && cuts.Count > 0)
                    {
                        foreach (var c in cuts)
                        {
                            string cid = Convert.ToString(c)?.Trim();
                            if (!string.IsNullOrEmpty(cid) && solidInfos.ContainsKey(cid))
                                targetIds.Add(cid);
                        }
                    }
                    else
                    {
                        foreach (var sid in solidOrder)
                        {
                            var si = solidInfos[sid];
                            if (si.HasAabb && ComputeAabbOverlapVolumeM3(si.Aabb, voidBb) > 1e-9)
                                targetIds.Add(sid);
                        }
                    }

                    double remainingVoid = voidVol;
                    foreach (var tid in targetIds)
                    {
                        if (remainingVoid <= 1e-9)
                            break;
                        var si = solidInfos[tid];
                        double cutEst = si.HasAabb
                            ? Math.Min(remainingVoid, ComputeAabbOverlapVolumeM3(si.Aabb, voidBb))
                            : Math.Min(remainingVoid, si.VolM3);
                        cutEst = Math.Min(cutEst, si.VolM3);
                        solidInfos[tid] = (Math.Max(0.0, si.VolM3 - cutEst), si.Aabb, si.HasAabb);
                        remainingVoid = Math.Max(0.0, remainingVoid - cutEst);
                    }
                }
            }

            double netVol = solidOrder.Sum(id => solidInfos[id].VolM3);
            return netVol > 1e-9 ? (double?)netVol : null;
        }

        internal static (int SolidCount, double VolumeM3, int MaterializedCount) MeasureFamilySolidsAndMaterials(
            Document famDoc,
            FamilyManager famMgr,
            HashSet<long> templateExtrusionIds)
        {
            var opts = new Options { ComputeReferences = false, IncludeNonVisibleObjects = false };

            double MeasureSolidVolumeFt3(Element e)
            {
                double v = 0.0;
                try
                {
                    var ge = e.get_Geometry(opts);
                    if (ge != null)
                    {
                        foreach (GeometryObject go in ge)
                            if (go is Solid s && s.Volume > 1e-9)
                                v += s.Volume;
                    }
                }
                catch { }
                return v;
            }

            bool HasAssignedMaterial(Element e)
            {
                try
                {
                    var mp = e.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
                    if (mp != null)
                    {
                        var assoc = famMgr?.GetAssociatedFamilyParameter(mp);
                        var mId = mp.AsElementId();
                        if (assoc != null || (mId != null && mId != ElementId.InvalidElementId))
                            return true;
                    }
                }
                catch { }
                return false;
            }

            var combinations = new List<MeasuredCombinationRecord>();
            foreach (GeomCombination gc in new FilteredElementCollector(famDoc).OfClass(typeof(GeomCombination)).Cast<GeomCombination>())
            {
                var rec = new MeasuredCombinationRecord
                {
                    Id = gc.Id.Value,
                    VolumeFt3 = MeasureSolidVolumeFt3(gc),
                    HasMaterial = HasAssignedMaterial(gc)
                };
                try
                {
                    var members = gc.AllMembers;
                    if (members != null)
                    {
                        foreach (CombinableElement ce in members)
                        {
                            if (ce != null && ce.IsValidObject)
                                rec.MemberIds.Add(ce.Id.Value);
                        }
                    }
                }
                catch { }
                combinations.Add(rec);
            }

            // GenericForm covers Extrusion, Blend, Sweep, SweptBlend and Revolution (ARC-123: blends were not counted).
            var genericForms = new List<MeasuredFormRecord>();
            foreach (GenericForm gf in new FilteredElementCollector(famDoc).OfClass(typeof(GenericForm)).Cast<GenericForm>())
            {
                bool isTemplate = templateExtrusionIds != null && templateExtrusionIds.Contains(gf.Id.Value);
                genericForms.Add(new MeasuredFormRecord
                {
                    Id = gf.Id.Value,
                    IsSolid = gf.IsSolid,
                    IsTemplate = isTemplate,
                    VolumeFt3 = (!gf.IsSolid || isTemplate) ? 0.0 : MeasureSolidVolumeFt3(gf),
                    HasMaterial = (!gf.IsSolid || isTemplate) ? false : HasAssignedMaterial(gf)
                });
            }

            var freeForms = new List<MeasuredFormRecord>();
            foreach (FreeFormElement ffe in new FilteredElementCollector(famDoc).OfClass(typeof(FreeFormElement)).Cast<FreeFormElement>())
            {
                freeForms.Add(new MeasuredFormRecord
                {
                    Id = ffe.Id.Value,
                    IsSolid = true,
                    IsTemplate = false,
                    VolumeFt3 = MeasureSolidVolumeFt3(ffe),
                    HasMaterial = HasAssignedMaterial(ffe)
                });
            }

            return AggregateFamilySolidsAndMaterials(combinations, genericForms, freeForms);
        }

        private static string ReadExprString(Dictionary<string, object> dict, string key)
        {
            if (dict == null || !dict.TryGetValue(key, out var val) || val == null)
                return "0";
            if (val is string s) return string.IsNullOrWhiteSpace(s) ? "0" : s.Trim();
            return Convert.ToDouble(val, CultureInfo.InvariantCulture).ToString("0.####", CultureInfo.InvariantCulture);
        }

        private static bool TryExtractNumericMm(object rawVal, out double mm)
        {
            mm = 0.0;
            if (rawVal == null) return false;
            object inner = rawVal;
            string unit = null;
            if (rawVal is Dictionary<string, object> dict && dict.TryGetValue("value", out var v))
            {
                inner = v;
                unit = JsonCodec.GetString(dict, "unit", string.Empty);
            }
            if (inner == null || inner is bool || inner is string) return false;
            try
            {
                double val = Convert.ToDouble(inner, CultureInfo.InvariantCulture);
                if (double.IsNaN(val) || double.IsInfinity(val)) return false;
                if (string.Equals(unit, "m", StringComparison.OrdinalIgnoreCase)) val *= 1000.0;
                else if (string.Equals(unit, "cm", StringComparison.OrdinalIgnoreCase)) val *= 10.0;
                else if (string.Equals(unit, "ft", StringComparison.OrdinalIgnoreCase)) val *= 304.8;
                mm = val;
                return true;
            }
            catch { return false; }
        }

        internal readonly struct MeasuredFormBboxRecord
        {
            public long Id { get; }
            public string FormKind { get; }
            public bool IsSolid { get; }
            public bool IsTemplate { get; }
            public bool HasBoundingBox { get; }
            public double MinXFt { get; }
            public double MaxXFt { get; }
            public double MinYFt { get; }
            public double MaxYFt { get; }
            public double MinZFt { get; }
            public double MaxZFt { get; }

            public MeasuredFormBboxRecord(
                long id,
                string formKind,
                bool isSolid,
                bool isTemplate,
                bool hasBoundingBox,
                double minXFt,
                double maxXFt,
                double minYFt,
                double maxYFt,
                double minZFt,
                double maxZFt)
            {
                Id = id;
                FormKind = formKind ?? string.Empty;
                IsSolid = isSolid;
                IsTemplate = isTemplate;
                HasBoundingBox = hasBoundingBox;
                MinXFt = minXFt;
                MaxXFt = maxXFt;
                MinYFt = minYFt;
                MaxYFt = maxYFt;
                MinZFt = minZFt;
                MaxZFt = maxZFt;
            }

            public static MeasuredFormBboxRecord FromMm(
                long id,
                string formKind,
                bool isSolid,
                double minXMm, double maxXMm,
                double minYMm, double maxYMm,
                double minZMm, double maxZMm,
                bool isTemplate = false)
            {
                return new MeasuredFormBboxRecord(
                    id,
                    formKind,
                    isSolid,
                    isTemplate,
                    hasBoundingBox: true,
                    minXMm * Tier2MmToFt, maxXMm * Tier2MmToFt,
                    minYMm * Tier2MmToFt, maxYMm * Tier2MmToFt,
                    minZMm * Tier2MmToFt, maxZMm * Tier2MmToFt);
            }
        }

        internal sealed class FlexGateBboxResult
        {
            public bool Passed { get; set; }
            public string FailureReason { get; set; }
            public int SolidCount { get; set; }
            public double ActualSpanXMm { get; set; }
            public double ActualSpanYMm { get; set; }
            public double ActualSpanZMm { get; set; }
        }

        private static bool IsValidRevitBoundingBox(BoundingBoxXYZ bb)
        {
            if (bb == null || bb.Min == null || bb.Max == null)
                return false;
            double minX = bb.Min.X, maxX = bb.Max.X;
            double minY = bb.Min.Y, maxY = bb.Max.Y;
            double minZ = bb.Min.Z, maxZ = bb.Max.Z;
            if (double.IsNaN(minX) || double.IsInfinity(minX) || double.IsNaN(maxX) || double.IsInfinity(maxX) ||
                double.IsNaN(minY) || double.IsInfinity(minY) || double.IsNaN(maxY) || double.IsInfinity(maxY) ||
                double.IsNaN(minZ) || double.IsInfinity(minZ) || double.IsNaN(maxZ) || double.IsInfinity(maxZ))
                return false;
            if (minX > maxX || minY > maxY || minZ > maxZ)
                return false;
            if (Math.Abs(minX) > 1e7 || Math.Abs(maxX) > 1e7 ||
                Math.Abs(minY) > 1e7 || Math.Abs(maxY) > 1e7 ||
                Math.Abs(minZ) > 1e7 || Math.Abs(maxZ) > 1e7)
                return false;
            return true;
        }

        private static BoundingBoxXYZ NormalizeRevitBoundingBox(BoundingBoxXYZ bb)
        {
            if (!IsValidRevitBoundingBox(bb))
                return null;
            var tr = bb.Transform;
            if (tr == null || tr.IsIdentity)
                return bb;

            double minX = double.MaxValue, maxX = double.MinValue;
            double minY = double.MaxValue, maxY = double.MinValue;
            double minZ = double.MaxValue, maxZ = double.MinValue;
            double[] xs = { bb.Min.X, bb.Max.X };
            double[] ys = { bb.Min.Y, bb.Max.Y };
            double[] zs = { bb.Min.Z, bb.Max.Z };
            for (int ix = 0; ix < 2; ix++)
            for (int iy = 0; iy < 2; iy++)
            for (int iz = 0; iz < 2; iz++)
            {
                var p = tr.OfPoint(new XYZ(xs[ix], ys[iy], zs[iz]));
                if (p.X < minX) minX = p.X; if (p.X > maxX) maxX = p.X;
                if (p.Y < minY) minY = p.Y; if (p.Y > maxY) maxY = p.Y;
                if (p.Z < minZ) minZ = p.Z; if (p.Z > maxZ) maxZ = p.Z;
            }
            var norm = new BoundingBoxXYZ
            {
                Min = new XYZ(minX, minY, minZ),
                Max = new XYZ(maxX, maxY, maxZ),
                Transform = Transform.Identity
            };
            return IsValidRevitBoundingBox(norm) ? norm : null;
        }

        /// <summary>
        /// Reads a tight model-space bounding box for any <see cref="GenericForm"/> (<see cref="Extrusion"/>,
        /// <see cref="Blend"/>, <see cref="Sweep"/>, <see cref="Revolution"/>, <see cref="SweptBlend"/>).
        /// Preserves existing <c>get_BoundingBox(null)</c> behavior for solid extrusions while falling back to
        /// <c>get_Geometry(opt)?.GetBoundingBox()</c> when <c>get_BoundingBox(null)</c> is null/invalid or
        /// potentially loose on curved/non-extrusion forms.
        /// </summary>
        private static BoundingBoxXYZ TryGetGenericFormBoundingBox(GenericForm gf, Options geomOpt)
        {
            if (gf == null)
                return null;

            BoundingBoxXYZ elemBb = null;
            try { elemBb = NormalizeRevitBoundingBox(gf.get_BoundingBox(null)); } catch { }

            if (gf is Extrusion && elemBb != null)
                return elemBb;

            BoundingBoxXYZ geomBb = null;
            try
            {
                var geom = gf.get_Geometry(geomOpt);
                if (geom != null)
                {
                    bool hasSolid = false;
                    foreach (GeometryObject go in geom)
                    {
                        if (go is Solid s && s.Volume > 1e-9)
                        {
                            hasSolid = true;
                            break;
                        }
                    }
                    if (hasSolid)
                        geomBb = NormalizeRevitBoundingBox(geom.GetBoundingBox());
                }
            }
            catch { }

            return geomBb ?? elemBb;
        }

        /// <summary>
        /// Pure-managed aggregator for solid <c>GenericForm</c> bounding boxes (ignoring void and template forms).
        /// </summary>
        internal static bool TryAggregateSolidFormSpansMm(
            IReadOnlyList<MeasuredFormBboxRecord> measuredForms,
            out int solidCount,
            out double spanXMm,
            out double spanYMm,
            out double spanZMm)
        {
            solidCount = 0;
            spanXMm = 0.0;
            spanYMm = 0.0;
            spanZMm = 0.0;

            if (measuredForms == null || measuredForms.Count == 0)
                return false;

            double minX = double.MaxValue, maxX = double.MinValue;
            double minY = double.MaxValue, maxY = double.MinValue;
            double minZ = double.MaxValue, maxZ = double.MinValue;
            int bboxCount = 0;

            foreach (var f in measuredForms)
            {
                if (!f.IsSolid || f.IsTemplate)
                    continue;
                solidCount++;

                if (!f.HasBoundingBox)
                    continue;
                if (double.IsNaN(f.MinXFt) || double.IsInfinity(f.MinXFt) || double.IsNaN(f.MaxXFt) || double.IsInfinity(f.MaxXFt) ||
                    double.IsNaN(f.MinYFt) || double.IsInfinity(f.MinYFt) || double.IsNaN(f.MaxYFt) || double.IsInfinity(f.MaxYFt) ||
                    double.IsNaN(f.MinZFt) || double.IsInfinity(f.MinZFt) || double.IsNaN(f.MaxZFt) || double.IsInfinity(f.MaxZFt))
                    continue;
                if (f.MinXFt > f.MaxXFt || f.MinYFt > f.MaxYFt || f.MinZFt > f.MaxZFt)
                    continue;

                if (f.MinXFt < minX) minX = f.MinXFt;
                if (f.MaxXFt > maxX) maxX = f.MaxXFt;
                if (f.MinYFt < minY) minY = f.MinYFt;
                if (f.MaxYFt > maxY) maxY = f.MaxYFt;
                if (f.MinZFt < minZ) minZ = f.MinZFt;
                if (f.MaxZFt > maxZ) maxZ = f.MaxZFt;
                bboxCount++;
            }

            if (bboxCount == 0)
                return false;

            spanXMm = Math.Round((maxX - minX) * Tier2FtToMm, 2);
            spanYMm = Math.Round((maxY - minY) * Tier2FtToMm, 2);
            spanZMm = Math.Round((maxZ - minZ) * Tier2FtToMm, 2);
            return true;
        }

        /// <summary>
        /// Pure-managed STRICT FLEX GATE validator comparing aggregated solid <c>GenericForm</c> X/Y/Z spans
        /// against AST-evaluated expected dimensions (ignoring void and template forms).
        /// </summary>
        internal static FlexGateBboxResult EvaluateFlexGateBbox(
            string typeName,
            int compiledParametricForms,
            IReadOnlyList<MeasuredFormBboxRecord> measuredForms,
            double? expectedSpanXMm,
            double? expectedSpanYMm,
            double? expectedSpanZMm,
            double flexToleranceMm)
        {
            TryAggregateSolidFormSpansMm(
                measuredForms,
                out int solidCount,
                out double actualX,
                out double actualY,
                out double actualZ);

            var result = new FlexGateBboxResult
            {
                Passed = true,
                FailureReason = null,
                SolidCount = solidCount,
                ActualSpanXMm = actualX,
                ActualSpanYMm = actualY,
                ActualSpanZMm = actualZ
            };

            if (compiledParametricForms <= 0 || solidCount <= 0)
                return result;

            if (expectedSpanXMm.HasValue && Math.Abs(actualX - expectedSpanXMm.Value) > flexToleranceMm)
            {
                result.Passed = false;
                result.FailureReason = FormattableString.Invariant(
                    $"flex_bbox_x_mismatch:{typeName}:actual={actualX},expected={expectedSpanXMm.Value:F1}");
                return result;
            }
            if (expectedSpanYMm.HasValue && Math.Abs(actualY - expectedSpanYMm.Value) > flexToleranceMm)
            {
                result.Passed = false;
                result.FailureReason = FormattableString.Invariant(
                    $"flex_bbox_y_mismatch:{typeName}:actual={actualY},expected={expectedSpanYMm.Value:F1}");
                return result;
            }
            if (expectedSpanZMm.HasValue && Math.Abs(actualZ - expectedSpanZMm.Value) > flexToleranceMm)
            {
                result.Passed = false;
                result.FailureReason = FormattableString.Invariant(
                    $"flex_bbox_z_mismatch:{typeName}:actual={actualZ},expected={expectedSpanZMm.Value:F1}");
                return result;
            }

            return result;
        }

        internal static void ComputeExpectedFormSpanMm(
            List<Dictionary<string, object>> formDefs,
            Dictionary<string, double> varsMm,
            out double? spanX,
            out double? spanZ)
        {
            ComputeExpectedFormSpanMm(formDefs, varsMm, out spanX, out _, out spanZ);
        }

        internal static void ComputeExpectedFormSpanMm(
            List<Dictionary<string, object>> formDefs,
            Dictionary<string, double> varsMm,
            out double? spanX,
            out double? spanY,
            out double? spanZ)
        {
            spanX = null;
            spanY = null;
            spanZ = null;
            if (formDefs == null || formDefs.Count == 0)
                return;

            double minX = double.MaxValue, maxX = double.MinValue;
            double minY = double.MaxValue, maxY = double.MinValue;
            double minZ = double.MaxValue, maxZ = double.MinValue;
            int countXZ = 0;
            int countY = 0;
            var known = varsMm != null ? varsMm.Keys.ToList() : new List<string>();

            foreach (var fd in formDefs)
            {
                if (fd == null || JsonCodec.GetBool(fd, "is_void", false)) continue;
                string kind = (JsonCodec.GetString(fd, "kind", "box_extrusion") ?? "box_extrusion").Trim().ToLowerInvariant();
                if (kind == "box_extrusion" ||
                    (kind == "extrusion" && (fd.ContainsKey("x0") || fd.ContainsKey("x1") || fd.ContainsKey("z0") || fd.ContainsKey("z1"))))
                {
                    try
                    {
                        double x0 = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(ReadExprString(fd, "x0"), known), varsMm);
                        double x1 = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(ReadExprString(fd, "x1"), known), varsMm);
                        double z0 = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(ReadExprString(fd, "z0"), known), varsMm);
                        double z1 = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(ReadExprString(fd, "z1"), known), varsMm);
                        minX = Math.Min(minX, Math.Min(x0, x1));
                        maxX = Math.Max(maxX, Math.Max(x0, x1));
                        minZ = Math.Min(minZ, Math.Min(z0, z1));
                        maxZ = Math.Max(maxZ, Math.Max(z0, z1));
                        countXZ++;

                        if (fd.ContainsKey("y0") || fd.ContainsKey("y1"))
                        {
                            double y0 = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(ReadExprString(fd, "y0"), known), varsMm);
                            double y1 = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(ReadExprString(fd, "y1"), known), varsMm);
                            minY = Math.Min(minY, Math.Min(y0, y1));
                            maxY = Math.Max(maxY, Math.Max(y0, y1));
                            countY++;
                        }
                    }
                    catch { }
                }
                else if ((kind == "polygon_extrusion" || kind == "extrusion") &&
                         ParametricFormulaEngine.TryEvaluatePolygonExtrusion(fd, varsMm, out var ep))
                {
                    minX = Math.Min(minX, ep.MinXMm);
                    maxX = Math.Max(maxX, ep.MaxXMm);
                    minY = Math.Min(minY, ep.MinYMm);
                    maxY = Math.Max(maxY, ep.MaxYMm);
                    minZ = Math.Min(minZ, ep.MinZMm);
                    maxZ = Math.Max(maxZ, ep.MaxZMm);
                    countXZ++;
                    countY++;
                }
                else if (kind == "blend" &&
                         ParametricFormulaEngine.TryEvaluateBlend(fd, varsMm, out var eb, out _))
                {
                    minX = Math.Min(minX, eb.MinXMm);
                    maxX = Math.Max(maxX, eb.MaxXMm);
                    minY = Math.Min(minY, eb.MinYMm);
                    maxY = Math.Max(maxY, eb.MaxYMm);
                    minZ = Math.Min(minZ, eb.MinZMm);
                    maxZ = Math.Max(maxZ, eb.MaxZMm);
                    countXZ++;
                    countY++;
                }
                else if ((kind == "revolve" || kind == "revolution") &&
                         ParametricFormulaEngine.TryEvaluateRevolveBoundsMm(
                             fd, varsMm,
                             out double rMinX, out double rMaxX,
                             out double rMinY, out double rMaxY,
                             out double rMinZ, out double rMaxZ))
                {
                    minX = Math.Min(minX, rMinX);
                    maxX = Math.Max(maxX, rMaxX);
                    minY = Math.Min(minY, rMinY);
                    maxY = Math.Max(maxY, rMaxY);
                    minZ = Math.Min(minZ, rMinZ);
                    maxZ = Math.Max(maxZ, rMaxZ);
                    countXZ++;
                    countY++;
                }
                else if ((kind == "sweep" || kind == "swept_blend") &&
                         ParametricFormulaEngine.TryEvaluateSweepBoundsMm(
                             fd, varsMm,
                             out double sMinX, out double sMaxX,
                             out double sMinY, out double sMaxY,
                             out double sMinZ, out double sMaxZ))
                {
                    minX = Math.Min(minX, sMinX);
                    maxX = Math.Max(maxX, sMaxX);
                    minY = Math.Min(minY, sMinY);
                    maxY = Math.Max(maxY, sMaxY);
                    minZ = Math.Min(minZ, sMinZ);
                    maxZ = Math.Max(maxZ, sMaxZ);
                    countXZ++;
                    countY++;
                }
            }
            if (countXZ > 0)
            {
                spanX = Math.Round(maxX - minX, 2);
                spanZ = Math.Round(maxZ - minZ, 2);
                if (countY == countXZ)
                    spanY = Math.Round(maxY - minY, 2);
            }
        }

        private static CurveArray BuildRevitExtrusionCurveArray(
            List<ParametricFormulaEngine.EvaluatedSketchCurve2D> curves,
            string plane,
            double sillMm,
            double shortTol)
        {
            XYZ MapPt(double uMm, double vMm)
            {
                var (x, y, z) = ParametricFormulaEngine.ProjectExtrusionSketchPoint3DMm(plane, uMm, vMm, sillMm);
                return new XYZ(x * Tier2MmToFt, y * Tier2MmToFt, z * Tier2MmToFt);
            }

            return BuildRevitSketchCurveArrayCore(curves, plane, MapPt, shortTol, "extrusion");
        }

        private static CurveArray BuildRevitBlendCurveArray(
            List<ParametricFormulaEngine.EvaluatedSketchCurve2D> curves,
            string plane,
            double wMm,
            double sillMm,
            double shortTol)
        {
            XYZ MapPt(double uMm, double vMm)
            {
                var (x, y, z) = ParametricFormulaEngine.ProjectBlendSketchPoint3DMm(plane, uMm, vMm, wMm, sillMm);
                return new XYZ(x * Tier2MmToFt, y * Tier2MmToFt, z * Tier2MmToFt);
            }

            return BuildRevitSketchCurveArrayCore(curves, plane, MapPt, shortTol, "blend");
        }

        private static CurveArray BuildRevitSketchCurveArrayCore(
            List<ParametricFormulaEngine.EvaluatedSketchCurve2D> curves,
            string plane,
            Func<double, double, XYZ> mapPt,
            double shortTol,
            string formLabel)
        {
            XYZ basisU = plane == "yz" ? XYZ.BasisY : XYZ.BasisX;
            XYZ basisV = plane == "xy" ? XYZ.BasisY : XYZ.BasisZ;
            double shortTolMm = shortTol * Tier2FtToMm;

            var ca = new CurveArray();
            foreach (var c in curves)
            {
                if (c.Kind == "line")
                {
                    XYZ p0 = mapPt(c.StartU, c.StartV);
                    XYZ p1 = mapPt(c.EndU, c.EndV);
                    if (p0.DistanceTo(p1) <= shortTol)
                        throw new InvalidOperationException($"Degenerate {formLabel} line segment shorter than ShortCurveTolerance ({p0.DistanceTo(p1) * Tier2FtToMm:F3} mm).");
                    ca.Append(Line.CreateBound(p0, p1));
                }
                else if (c.Kind == "arc")
                {
                    XYZ p0 = mapPt(c.StartU, c.StartV);
                    XYZ p1 = mapPt(c.EndU, c.EndV);
                    XYZ pm = mapPt(c.MidU, c.MidV);
                    if (p0.DistanceTo(p1) <= shortTol)
                        throw new InvalidOperationException($"Degenerate {formLabel} arc chord shorter than ShortCurveTolerance.");
                    var arcKind = ParametricFormulaEngine.ClassifyArcForRevit(
                        c.StartU, c.StartV, c.MidU, c.MidV, c.EndU, c.EndV,
                        shortTolMm, out string arcErr);
                    if (arcKind == ParametricFormulaEngine.RevitArcBuildKind.Invalid)
                        throw new InvalidOperationException($"Invalid {formLabel} arc segment: {arcErr}");
                    if (arcKind == ParametricFormulaEngine.RevitArcBuildKind.LineFallback
                        || p0.DistanceTo(pm) <= shortTol
                        || p1.DistanceTo(pm) <= shortTol)
                    {
                        ca.Append(Line.CreateBound(p0, p1));
                    }
                    else
                    {
                        ca.Append(Arc.Create(p0, p1, pm));
                    }
                }
                else if (c.Kind == "elliptical_arc")
                {
                    XYZ center = mapPt(c.CenterU, c.CenterV);
                    double rxFt = c.RxMm * Tier2MmToFt;
                    double ryFt = c.RyMm * Tier2MmToFt;
                    if (rxFt <= shortTol || ryFt <= shortTol)
                        throw new InvalidOperationException($"Degenerate {formLabel} elliptical_arc radius.");
                    double rotRad = c.RotationDeg * Math.PI / 180.0;
                    double cr = Math.Cos(rotRad);
                    double sr = Math.Sin(rotRad);
                    XYZ xAxis = (basisU * cr + basisV * sr).Normalize();
                    XYZ yAxis = (basisU * (-sr) + basisV * cr).Normalize();
                    double a0 = c.StartDeg * Math.PI / 180.0;
                    double a1 = c.EndDeg * Math.PI / 180.0;
                    Curve ell = a1 > a0
                        ? Ellipse.CreateCurve(center, rxFt, ryFt, xAxis, yAxis, a0, a1)
                        : Ellipse.CreateCurve(center, rxFt, ryFt, xAxis, yAxis, a1, a0).CreateReversed();
                    ca.Append(ell);
                }
            }
            if (ca.Size < 2)
                throw new InvalidOperationException($"Revit {formLabel} requires at least 2 curve segments per contour.");
            return ca;
        }

        private static CurveArrArray MakeRectCurveArrArray(double x0, double y0, double x1, double y1, double z)
        {
            var loop = new CurveArray();
            var p0 = new XYZ(x0, y0, z);
            var p1 = new XYZ(x1, y0, z);
            var p2 = new XYZ(x1, y1, z);
            var p3 = new XYZ(x0, y1, z);
            loop.Append(Line.CreateBound(p0, p1));
            loop.Append(Line.CreateBound(p1, p2));
            loop.Append(Line.CreateBound(p2, p3));
            loop.Append(Line.CreateBound(p3, p0));
            var arr = new CurveArrArray();
            arr.Append(loop);
            return arr;
        }

        private static Reference FindExtrusionSideFace(Extrusion ext, XYZ expectedNormal, double expectedCoordFt, int axis)
        {
            var opt = new Options
            {
                ComputeReferences = true,
                IncludeNonVisibleObjects = true,
                DetailLevel = ViewDetailLevel.Fine
            };
            var geom = ext.get_Geometry(opt);
            if (geom == null) return null;

            Reference best = null;
            double bestDist = double.MaxValue;
            foreach (var obj in geom)
            {
                if (obj is Solid s && s.Faces.Size > 0)
                {
                    foreach (Face f in s.Faces)
                    {
                        // Solid extrusions have outward normals (+expectedNormal), whereas Void extrusions
                        // in Revit have inward-pointing planar face normals (-expectedNormal). Using Math.Abs
                        // matches both while exact coordinate filtering distinguishes opposite side faces.
                        if (f is PlanarFace pf && Math.Abs(pf.FaceNormal.DotProduct(expectedNormal)) > 0.99)
                        {
                            double c = axis == 0 ? pf.Origin.X : (axis == 1 ? pf.Origin.Y : pf.Origin.Z);
                            double d = Math.Abs(c - expectedCoordFt);
                            if (d < bestDist && d < 5.0 * Tier2MmToFt)
                            {
                                bestDist = d;
                                best = pf.Reference;
                            }
                        }
                    }
                }
            }
            return best;
        }

        private static void AlignExtrusionSideFaces(
            Document famDoc,
            View planView,
            Extrusion ext,
            ReferencePlane rpX0,
            ReferencePlane rpX1,
            ReferencePlane rpY0,
            ReferencePlane rpY1,
            double x0Ft,
            double x1Ft,
            double y0Ft,
            double y1Ft,
            string formId)
        {
            var fL = FindExtrusionSideFace(ext, -XYZ.BasisX, x0Ft, 0);
            var fR = FindExtrusionSideFace(ext,  XYZ.BasisX, x1Ft, 0);
            var fI = FindExtrusionSideFace(ext, -XYZ.BasisY, y0Ft, 1);
            var fE = FindExtrusionSideFace(ext,  XYZ.BasisY, y1Ft, 1);

            if (fL == null || fR == null || fI == null || fE == null)
                throw new InvalidOperationException($"Could not locate all 4 side faces on {formId} (L={fL != null}, R={fR != null}, I={fI != null}, E={fE != null}).");

            famDoc.FamilyCreate.NewAlignment(planView, rpX0.GetReference(), fL).IsLocked = true;
            famDoc.FamilyCreate.NewAlignment(planView, rpX1.GetReference(), fR).IsLocked = true;
            famDoc.FamilyCreate.NewAlignment(planView, rpY0.GetReference(), fI).IsLocked = true;
            famDoc.FamilyCreate.NewAlignment(planView, rpY1.GetReference(), fE).IsLocked = true;
        }

        private static void ApplyTypeValuesToFamilyManager(
            BimBuildContext b,
            Document famDoc,
            FamilyManager famMgr,
            List<Dictionary<string, object>> paramDefs,
            Dictionary<string, FamilyParameter> paramMap,
            Dictionary<string, object> typeOverrides,
            string defKey)
        {
            foreach (var pd in paramDefs)
            {
                string pn = JsonCodec.GetString(pd, "name")?.Trim();
                if (!string.IsNullOrEmpty(pn) && pd.TryGetValue("default", out var defVal) && defVal != null &&
                    paramMap.TryGetValue(pn, out var fp))
                {
                    TrySetFamilyManagerValueWithMaterial(b, famDoc, famMgr, fp, defVal, b.Ctx, defKey);
                }
            }
            if (typeOverrides != null)
            {
                foreach (var kv in typeOverrides)
                {
                    if (paramMap.TryGetValue(kv.Key, out var fp))
                        TrySetFamilyManagerValueWithMaterial(b, famDoc, famMgr, fp, kv.Value, b.Ctx, defKey);
                }
            }
        }

        private static void TrySetFamilyManagerValueWithMaterial(
            BimBuildContext b,
            Document famDoc,
            FamilyManager famMgr,
            FamilyParameter fp,
            object rawVal,
            CoordContext ctx,
            string defKey)
        {
            if (fp == null || rawVal == null || fp.IsReadOnly)
                return;
            if (fp.StorageType == StorageType.ElementId)
            {
                string matName = Convert.ToString(rawVal)?.Trim();
                if (!string.IsNullOrEmpty(matName))
                {
                    var matId = ResolveOrCreateFamilyMaterial(b, famDoc, matName, defKey);
                    if (matId != null && matId != ElementId.InvalidElementId)
                    {
                        try { famMgr.Set(fp, matId); } catch { }
                    }
                }
                return;
            }
            TrySetFamilyManagerValue(famMgr, fp, rawVal, ctx);
        }

        /// <summary>
        /// After a lossless reload (`overwriteParameterValues = false`), selectively syncs ONLY IR-owned
        /// parameter values onto loaded FamilySymbols while leaving coordinator parameters untouched
        /// (`Type Comments`, `Fire Rating`, `Keynote`, `Cost`, `Mark`, etc.).
        /// </summary>
        private static void SyncIrOwnedTypeParametersOnLoadedFamily(
            BimBuildContext b,
            Family family,
            Dictionary<string, object> def,
            string defKey)
        {
            if (family == null || !family.IsValidObject || def == null)
                return;
            if (!def.TryGetValue("types", out var tObj) || !(tObj is IList<object> typesList))
                return;

            var symbols = family.GetFamilySymbolIds()
                .Select(id => b.Doc.GetElement(id) as FamilySymbol)
                .Where(s => s != null && s.IsValidObject)
                .ToList();

            var defaultParams = new Dictionary<string, object>(StringComparer.OrdinalIgnoreCase);
            if (def.TryGetValue("parameters", out var pObj) && pObj is IList<object> pList)
            {
                foreach (var pd in pList.OfType<Dictionary<string, object>>())
                {
                    string pn = JsonCodec.GetString(pd, "name")?.Trim();
                    string scope = JsonCodec.GetString(pd, "scope", "type");
                    if (!string.IsNullOrEmpty(pn) && !string.Equals(scope, "instance", StringComparison.OrdinalIgnoreCase) &&
                        pd.TryGetValue("default", out var dv) && dv != null)
                    {
                        defaultParams[pn] = dv;
                    }
                }
            }

            foreach (var td in typesList.OfType<Dictionary<string, object>>())
            {
                string tName = JsonCodec.GetString(td, "name")?.Trim();
                if (string.IsNullOrEmpty(tName)) continue;
                var sym = symbols.FirstOrDefault(s => string.Equals(s.Name, tName, StringComparison.OrdinalIgnoreCase));
                if (sym == null) continue;

                var merged = new Dictionary<string, object>(defaultParams, StringComparer.OrdinalIgnoreCase);
                var overrides = JsonCodec.GetObject(td, "values");
                if (overrides != null)
                {
                    foreach (var kv in overrides)
                        merged[kv.Key] = kv.Value;
                }

                foreach (var kv in merged)
                {
                    TrySetSymbolParameterLocaleSafe(b, sym, kv.Key, kv.Value, $"{defKey}:{tName}");
                }
            }
        }

        private static void TrySetSymbolParameterLocaleSafe(
            BimBuildContext b,
            FamilySymbol sym,
            string paramName,
            object rawVal,
            string ctxKey)
        {
            if (sym == null || string.IsNullOrWhiteSpace(paramName) || rawVal == null)
                return;

            Parameter p = sym.LookupParameter(paramName);
            if (p == null)
            {
                if (paramName.Equals("Width", StringComparison.OrdinalIgnoreCase))
                    p = sym.get_Parameter(BuiltInParameter.DOOR_WIDTH) ?? sym.get_Parameter(BuiltInParameter.FAMILY_WIDTH_PARAM);
                else if (paramName.Equals("Height", StringComparison.OrdinalIgnoreCase))
                    p = sym.get_Parameter(BuiltInParameter.DOOR_HEIGHT) ?? sym.get_Parameter(BuiltInParameter.FAMILY_HEIGHT_PARAM) ?? sym.get_Parameter(BuiltInParameter.FURNITURE_HEIGHT);
            }

            if (p == null || p.IsReadOnly)
                return;

            if (p.StorageType == StorageType.ElementId)
            {
                string matName = Convert.ToString(rawVal)?.Trim();
                if (!string.IsNullOrEmpty(matName) && b.MaterialsByName.TryGetValue(matName, out var mat))
                {
                    try { p.Set(mat.Id); } catch { }
                }
                return;
            }

            TrySetParameter(b, sym, p.Definition.Name, rawVal, ctxKey);
        }
    }
}
