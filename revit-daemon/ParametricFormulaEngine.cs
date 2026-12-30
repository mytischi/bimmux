using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Text;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed formula AST, evaluator, dimensional unit annotator, and Revit formula transpiler
    /// for BIMCraft -> Revit Tier-2 parametric family compilation (ARC-67).
    /// Zero RevitAPI references so all methods execute directly in headless xUnit tests.
    /// </summary>
    internal static partial class ParametricFormulaEngine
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
    }
}
