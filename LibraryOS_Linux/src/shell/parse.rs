pub const MAX_NODES: usize = 256;

const NONE: u16 = u16::MAX;
const MAX_SOURCE_LENGTH: usize = 4096;
const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Simple,
    Group,
    If,
    While,
    Until,
    For,
    Select,
    Case,
    CaseArm,
    Function,
    Arithmetic,
    And,
    Or,
    Pipeline,
    Not,
}

#[derive(Clone, Copy, Debug)]
pub struct Node {
    pub kind: NodeKind,
    pub next: u16,
    pub child: u16,
    pub aux: u16,
    pub third: u16,
    pub start: u16,
    pub end: u16,
    pub aux_start: u16,
    pub aux_end: u16,
    pub third_start: u16,
    pub third_end: u16,
}

impl Node {
    const EMPTY: Self = Self {
        kind: NodeKind::Simple,
        next: NONE,
        child: NONE,
        aux: NONE,
        third: NONE,
        start: NONE,
        end: NONE,
        aux_start: NONE,
        aux_end: NONE,
        third_start: NONE,
        third_end: NONE,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError {
    None,
    Syntax,
    TooLarge,
    TooDeep,
}

#[derive(Clone, Copy, Debug)]
pub struct Program {
    pub nodes: [Node; MAX_NODES],
    pub count: usize,
    pub root: u16,
    pub error: ParseError,
    pub incomplete: bool,
    pub source: [u8; MAX_SOURCE_LENGTH],
    pub source_length: usize,
}

impl Program {
    const fn empty() -> Self {
        Self {
            nodes: [Node::EMPTY; MAX_NODES],
            count: 0,
            root: NONE,
            error: ParseError::None,
            incomplete: false,
            source: [0; MAX_SOURCE_LENGTH],
            source_length: 0,
        }
    }

    pub fn node(&self, index: u16) -> Option<&Node> {
        (index != NONE && (index as usize) < self.count).then(|| &self.nodes[index as usize])
    }

    pub fn is_complete(&self) -> bool {
        self.error == ParseError::None && !self.incomplete
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenKind {
    Eof,
    Word,
    Newline,
    Semi,
    SemiSemi,
    And,
    Or,
    Pipe,
    Amp,
    LParen,
    RParen,
}

#[derive(Clone, Copy, Debug)]
struct Token {
    kind: TokenKind,
    start: usize,
    end: usize,
    plain: bool,
}

impl Token {
    const fn new(kind: TokenKind, start: usize, end: usize) -> Self {
        Self {
            kind,
            start,
            end,
            plain: true,
        }
    }
}

struct Lexer<'a> {
    source: &'a [u8],
    pos: usize,
    incomplete: bool,
    conditional: bool,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a [u8]) -> Self {
        Self {
            source,
            pos: 0,
            incomplete: false,
            conditional: false,
        }
    }

    fn next_token(&mut self) -> Token {
        loop {
            while self.pos < self.source.len()
                && matches!(self.source[self.pos], b' ' | b'\t' | b'\r' | 0x0b | 0x0c)
            {
                self.pos += 1;
            }
            if self.pos == self.source.len() {
                return Token::new(TokenKind::Eof, self.pos, self.pos);
            }
            let start = self.pos;
            let byte = self.source[self.pos];
            if self.conditional
                && ((byte == b'&' && self.source.get(self.pos + 1) == Some(&b'&'))
                    || (byte == b'|' && self.source.get(self.pos + 1) == Some(&b'|')))
            {
                let token = self.word();
                self.update_conditional(token);
                return token;
            }
            match byte {
                b'\n' => {
                    self.pos += 1;
                    return Token::new(TokenKind::Newline, start, self.pos);
                }
                b'#' => {
                    while self.pos < self.source.len() && self.source[self.pos] != b'\n' {
                        self.pos += 1;
                    }
                }
                b';' => {
                    self.pos += 1;
                    let kind = if self.source.get(self.pos) == Some(&b';') {
                        self.pos += 1;
                        TokenKind::SemiSemi
                    } else {
                        TokenKind::Semi
                    };
                    return Token::new(kind, start, self.pos);
                }
                b'&' => {
                    self.pos += 1;
                    if self.source.get(self.pos) == Some(&b'&') {
                        self.pos += 1;
                        return Token::new(TokenKind::And, start, self.pos);
                    }
                    if self.source.get(self.pos) == Some(&b'>') {
                        self.pos = start;
                        return self.word();
                    }
                    return Token::new(TokenKind::Amp, start, self.pos);
                }
                b'|' => {
                    self.pos += 1;
                    let kind = if self.source.get(self.pos) == Some(&b'|') {
                        self.pos += 1;
                        TokenKind::Or
                    } else {
                        TokenKind::Pipe
                    };
                    return Token::new(kind, start, self.pos);
                }
                b'(' => {
                    self.pos += 1;
                    return Token::new(TokenKind::LParen, start, self.pos);
                }
                b')' => {
                    self.pos += 1;
                    return Token::new(TokenKind::RParen, start, self.pos);
                }
                _ => {
                    let token = self.word();
                    self.update_conditional(token);
                    return token;
                }
            }
        }
    }

    fn update_conditional(&mut self, token: Token) {
        if token.kind == TokenKind::Word && token.plain {
            let word = &self.source[token.start..token.end];
            if word == b"[[" {
                self.conditional = true;
            } else if word == b"]]" {
                self.conditional = false;
            }
        }
    }

    fn word(&mut self) -> Token {
        let start = self.pos;
        let mut plain = true;
        while self.pos < self.source.len() {
            if self.source[self.pos..].starts_with(b"$((") {
                plain = false;
                self.pos += 3;
                let mut depth = 2usize;
                while self.pos < self.source.len() {
                    match self.source[self.pos] {
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                self.pos += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    self.pos += 1;
                }
                if depth != 0 {
                    self.incomplete = true;
                    return Token::new(TokenKind::Eof, self.pos, self.pos);
                }
                continue;
            }
            let byte = self.source[self.pos];
            match byte {
                b'\\' => {
                    plain = false;
                    self.pos += 1;
                    if self.pos == self.source.len() {
                        self.incomplete = true;
                        return Token::new(TokenKind::Eof, self.pos, self.pos);
                    }
                    if self.source[self.pos] == b'\n' {
                        self.pos += 1;
                        continue;
                    }
                    self.pos += 1;
                }
                b'\'' => {
                    plain = false;
                    self.pos += 1;
                    let mut closed = false;
                    while self.pos < self.source.len() {
                        if self.source[self.pos] == b'\'' {
                            self.pos += 1;
                            closed = true;
                            break;
                        }
                        self.pos += 1;
                    }
                    if !closed {
                        self.incomplete = true;
                        return Token::new(TokenKind::Eof, self.pos, self.pos);
                    }
                }
                b'"' | b'`' => {
                    plain = false;
                    let quote = byte;
                    self.pos += 1;
                    let mut closed = false;
                    while self.pos < self.source.len() {
                        if self.source[self.pos] == b'\\' {
                            self.pos += 1;
                            if self.pos == self.source.len() {
                                self.incomplete = true;
                                return Token::new(TokenKind::Eof, self.pos, self.pos);
                            }
                            self.pos += 1;
                        } else if self.source[self.pos] == quote {
                            self.pos += 1;
                            closed = true;
                            break;
                        } else {
                            self.pos += 1;
                        }
                    }
                    if !closed {
                        self.incomplete = true;
                        return Token::new(TokenKind::Eof, self.pos, self.pos);
                    }
                }
                b'\n' | b';' | b'(' | b')' => break,
                b'|' if self.pos > start && self.source.get(self.pos - 1) == Some(&b'>') => {
                    self.pos += 1;
                }
                b'|' if !self.conditional => break,
                b'&' if !self.conditional
                    && self.source.get(self.pos + 1) != Some(&b'>')
                    && (self.pos == start || self.source.get(self.pos - 1) != Some(&b'>')) =>
                {
                    break;
                }
                b if b.is_ascii_whitespace() => break,
                _ => self.pos += 1,
            }
        }
        Token {
            kind: TokenKind::Word,
            start,
            end: self.pos,
            plain,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    Top,
    Brace,
    Fi,
    Done,
    Arm,
    Then,
    Do,
}

struct Parser<'a> {
    source: &'a [u8],
    lexer: Lexer<'a>,
    token: Token,
    cached: bool,
    program: Program,
    depth: usize,
    if_depth: usize,
}

type PResult<T> = Result<T, ()>;

impl<'a> Parser<'a> {
    fn new(source: &'a [u8]) -> Self {
        Self {
            source,
            lexer: Lexer::new(source),
            token: Token::new(TokenKind::Eof, 0, 0),
            cached: false,
            program: Program::empty(),
            depth: 0,
            if_depth: 0,
        }
    }

    fn peek(&mut self) -> Token {
        if !self.cached {
            self.token = self.lexer.next_token();
            self.cached = true;
        }
        self.token
    }

    fn bump(&mut self) -> Token {
        let token = self.peek();
        self.cached = false;
        token
    }

    fn at_word(&mut self, word: &[u8]) -> bool {
        let token = self.peek();
        token.kind == TokenKind::Word && token.plain && &self.source[token.start..token.end] == word
    }

    fn at_stop(&mut self, stop: Stop) -> bool {
        match stop {
            Stop::Top => false,
            Stop::Brace => self.at_word(b"}"),
            Stop::Fi => self.at_word(b"elif") || self.at_word(b"else") || self.at_word(b"fi"),
            Stop::Done => self.at_word(b"done"),
            Stop::Arm => false,
            Stop::Then => self.at_word(b"then"),
            Stop::Do => self.at_word(b"do"),
        }
    }

    fn skip_newlines(&mut self) -> PResult<()> {
        while self.peek().kind == TokenKind::Newline {
            self.bump();
        }
        Ok(())
    }

    fn fail<T>(&mut self, error: ParseError) -> PResult<T> {
        if self.program.error == ParseError::None {
            self.program.error = error;
        }
        Err(())
    }

    fn unfinished<T>(&mut self) -> PResult<T> {
        if self.program.error == ParseError::None {
            self.program.incomplete = true;
        }
        Err(())
    }

    fn push(&mut self, kind: NodeKind) -> PResult<u16> {
        if self.program.count == MAX_NODES {
            return self.fail(ParseError::TooLarge);
        }
        let index = self.program.count as u16;
        self.program.count += 1;
        self.program.nodes[index as usize] = Node {
            kind,
            ..Node::EMPTY
        };
        Ok(index)
    }

    fn append(&mut self, head: &mut u16, tail: &mut u16, node: u16) {
        if *head == NONE {
            *head = node;
        } else {
            self.program.nodes[*tail as usize].next = node;
        }
        *tail = node;
    }

    fn expect_kind(&mut self, kind: TokenKind) -> PResult<Token> {
        let token = self.peek();
        if token.kind == kind {
            Ok(self.bump())
        } else if token.kind == TokenKind::Eof {
            self.unfinished()
        } else {
            self.fail(ParseError::Syntax)
        }
    }

    fn expect_word(&mut self, word: &[u8]) -> PResult<Token> {
        if self.at_word(word) {
            Ok(self.bump())
        } else if self.peek().kind == TokenKind::Eof {
            self.unfinished()
        } else {
            self.fail(ParseError::Syntax)
        }
    }

    fn expect_any_word(&mut self) -> PResult<Token> {
        let token = self.peek();
        if token.kind == TokenKind::Word {
            Ok(self.bump())
        } else if token.kind == TokenKind::Eof {
            self.unfinished()
        } else {
            self.fail(ParseError::Syntax)
        }
    }

    fn parse_list(&mut self, stop: Stop) -> PResult<u16> {
        if self.depth == MAX_DEPTH {
            return self.fail(ParseError::TooDeep);
        }
        self.depth += 1;
        let result = self.parse_list_inner(stop);
        self.depth -= 1;
        result
    }

    fn parse_list_inner(&mut self, stop: Stop) -> PResult<u16> {
        let mut head = NONE;
        let mut tail = NONE;
        loop {
            self.skip_newlines()?;
            if stop == Stop::Arm && self.peek().kind == TokenKind::SemiSemi {
                break;
            }
            if self.at_stop(stop) {
                break;
            }
            let token = self.peek();
            match token.kind {
                TokenKind::Eof => {
                    if stop != Stop::Top && self.program.error == ParseError::None {
                        self.program.incomplete = true;
                    }
                    break;
                }
                TokenKind::Semi | TokenKind::SemiSemi => return self.fail(ParseError::Syntax),
                _ => {}
            }
            let node = self.parse_and_or()?;
            self.append(&mut head, &mut tail, node);
            let separated = matches!(
                self.peek().kind,
                TokenKind::Newline | TokenKind::Semi | TokenKind::Eof
            ) || self.at_stop(stop)
                || (stop == Stop::Arm && self.peek().kind == TokenKind::SemiSemi);
            if !separated {
                return self.fail(ParseError::Syntax);
            }
            if self.peek().kind == TokenKind::Newline {
                self.skip_newlines()?;
            } else if self.peek().kind == TokenKind::Semi {
                self.bump();
                self.skip_newlines()?;
            }
        }
        Ok(head)
    }

    fn parse_and_or(&mut self) -> PResult<u16> {
        let mut left = self.parse_not()?;
        loop {
            let kind = match self.peek().kind {
                TokenKind::And => NodeKind::And,
                TokenKind::Or => NodeKind::Or,
                _ => break,
            };
            self.bump();
            self.skip_newlines()?;
            let right = self.parse_not()?;
            let start = self.program.nodes[left as usize].start;
            let end = self.program.nodes[right as usize].end;
            let node = self.push(kind)?;
            self.program.nodes[node as usize].child = left;
            self.program.nodes[node as usize].aux = right;
            self.program.nodes[node as usize].start = start;
            self.program.nodes[node as usize].end = end;
            left = node;
        }
        Ok(left)
    }

    fn parse_not(&mut self) -> PResult<u16> {
        let (count, start) = self.not_prefix()?;
        let node = self.parse_pipeline()?;
        self.apply_nots(node, count, start)
    }

    fn parse_not_command(&mut self) -> PResult<u16> {
        let (count, start) = self.not_prefix()?;
        let node = self.parse_command()?;
        self.apply_nots(node, count, start)
    }

    fn not_prefix(&mut self) -> PResult<(usize, u16)> {
        let mut count = 0usize;
        let mut start = NONE;
        while self.at_word(b"!") {
            if start == NONE {
                start = self.peek().start as u16;
            }
            self.bump();
            count += 1;
            if count > MAX_DEPTH {
                return self.fail(ParseError::TooDeep);
            }
            self.skip_newlines()?;
        }
        Ok((count, start))
    }

    fn apply_nots(&mut self, mut node: u16, count: usize, start: u16) -> PResult<u16> {
        for _ in 0..count {
            let end = self.program.nodes[node as usize].end;
            let parent = self.push(NodeKind::Not)?;
            self.program.nodes[parent as usize].child = node;
            self.program.nodes[parent as usize].start = start;
            self.program.nodes[parent as usize].end = end;
            node = parent;
        }
        Ok(node)
    }

    fn parse_pipeline(&mut self) -> PResult<u16> {
        let head = self.parse_command()?;
        let mut tail = head;
        let mut piped = false;
        while self.peek().kind == TokenKind::Pipe {
            self.bump();
            self.skip_newlines()?;
            let right = self.parse_not_command()?;
            self.program.nodes[tail as usize].next = right;
            tail = right;
            piped = true;
        }
        if !piped {
            return Ok(head);
        }
        let start = self.program.nodes[head as usize].start;
        let end = self.program.nodes[tail as usize].end;
        let node = self.push(NodeKind::Pipeline)?;
        self.program.nodes[node as usize].child = head;
        self.program.nodes[node as usize].start = start;
        self.program.nodes[node as usize].end = end;
        Ok(node)
    }

    fn parse_command(&mut self) -> PResult<u16> {
        let token = self.peek();
        match token.kind {
            TokenKind::Eof => self.unfinished(),
            TokenKind::LParen => self.parse_arithmetic(),
            TokenKind::Word if token.plain && self.is_reserved(token) => {
                let word = &self.source[token.start..token.end];
                match word {
                    b"if" => self.parse_if(),
                    b"while" => self.parse_loop(NodeKind::While),
                    b"until" => self.parse_loop(NodeKind::Until),
                    b"for" => self.parse_for(NodeKind::For),
                    b"select" => self.parse_for(NodeKind::Select),
                    b"case" => self.parse_case(),
                    b"function" => self.parse_function(),
                    b"{" => {
                        let open = self.bump();
                        self.parse_group(open, NodeKind::Group, NONE, NONE)
                    }
                    _ => self.fail(ParseError::Syntax),
                }
            }
            TokenKind::Word => {
                let first = self.bump();
                if first.plain && self.peek().kind == TokenKind::LParen {
                    self.parse_name_function(first)
                } else {
                    self.parse_simple(first)
                }
            }
            _ => self.fail(ParseError::Syntax),
        }
    }

    fn is_reserved(&self, token: Token) -> bool {
        matches!(
            &self.source[token.start..token.end],
            b"if"
                | b"then"
                | b"else"
                | b"elif"
                | b"fi"
                | b"while"
                | b"until"
                | b"for"
                | b"select"
                | b"do"
                | b"done"
                | b"case"
                | b"esac"
                | b"in"
                | b"function"
                | b"{"
                | b"}"
        )
    }

    fn parse_simple(&mut self, first: Token) -> PResult<u16> {
        let mut end = first.end;
        while self.peek().kind == TokenKind::Word {
            end = self.bump().end;
        }
        if self.peek().kind == TokenKind::Eof && self.lexer.incomplete {
            end = self.source.len();
        }
        let node = self.push(NodeKind::Simple)?;
        self.program.nodes[node as usize].start = first.start as u16;
        self.program.nodes[node as usize].end = end as u16;
        Ok(node)
    }

    fn parse_if(&mut self) -> PResult<u16> {
        let open = self.expect_word(b"if")?;
        self.parse_if_after(open)
    }

    fn parse_if_after(&mut self, open: Token) -> PResult<u16> {
        if self.if_depth == MAX_DEPTH {
            return self.fail(ParseError::TooDeep);
        }
        self.if_depth += 1;
        let result = self.parse_if_node(open);
        self.if_depth -= 1;
        result
    }

    fn parse_if_node(&mut self, open: Token) -> PResult<u16> {
        let node = self.push(NodeKind::If)?;
        self.program.nodes[node as usize].start = open.start as u16;
        let condition = self.parse_list(Stop::Then)?;
        self.program.nodes[node as usize].child = condition;
        self.expect_word(b"then")?;
        if condition == NONE {
            return self.fail(ParseError::Syntax);
        }
        let then_list = self.parse_list(Stop::Fi)?;
        self.program.nodes[node as usize].aux = then_list;
        let end = if self.at_word(b"elif") {
            let elif = self.bump();
            let nested = self.parse_if_after(elif)?;
            self.program.nodes[node as usize].third = nested;
            self.program.nodes[nested as usize].end as usize
        } else if self.at_word(b"else") {
            self.bump();
            let else_list = self.parse_list(Stop::Fi)?;
            self.program.nodes[node as usize].third = else_list;
            self.expect_word(b"fi")?.end
        } else {
            self.expect_word(b"fi")?.end
        };
        self.program.nodes[node as usize].end = end as u16;
        Ok(node)
    }

    fn parse_loop(&mut self, kind: NodeKind) -> PResult<u16> {
        let open = self.bump();
        let node = self.push(kind)?;
        self.program.nodes[node as usize].start = open.start as u16;
        let condition = self.parse_list(Stop::Do)?;
        self.program.nodes[node as usize].child = condition;
        self.expect_word(b"do")?;
        if condition == NONE {
            return self.fail(ParseError::Syntax);
        }
        let body = self.parse_list(Stop::Done)?;
        self.program.nodes[node as usize].aux = body;
        let end = self.expect_word(b"done")?.end;
        self.program.nodes[node as usize].end = end as u16;
        Ok(node)
    }

    fn parse_for(&mut self, kind: NodeKind) -> PResult<u16> {
        let open = self.bump();
        let node = self.push(kind)?;
        self.program.nodes[node as usize].start = open.start as u16;
        if self.peek().kind == TokenKind::LParen {
            let (start, end) = self.parse_arithmetic_inner()?;
            self.program.nodes[node as usize].aux_start = start as u16;
            self.program.nodes[node as usize].aux_end = start as u16;
            self.program.nodes[node as usize].third_start = start as u16;
            self.program.nodes[node as usize].third_end = end as u16;
        } else {
            let name = self.expect_any_word()?;
            self.program.nodes[node as usize].aux_start = name.start as u16;
            self.program.nodes[node as usize].aux_end = name.end as u16;
            self.program.nodes[node as usize].aux = 1;
            self.skip_newlines()?;
            let mut first = NONE;
            let mut last = NONE;
            if self.at_word(b"in") {
                self.program.nodes[node as usize].aux = 0;
                self.bump();
                self.skip_newlines()?;
                loop {
                    let token = self.peek();
                    match token.kind {
                        TokenKind::Word => {
                            if first == NONE {
                                first = token.start as u16;
                            }
                            last = token.end as u16;
                            self.bump();
                        }
                        TokenKind::Semi | TokenKind::Newline | TokenKind::Eof => break,
                        _ => return self.fail(ParseError::Syntax),
                    }
                }
            }
            if first == NONE {
                let empty = self.peek().start as u16;
                self.program.nodes[node as usize].third_start = empty;
                self.program.nodes[node as usize].third_end = empty;
            } else {
                self.program.nodes[node as usize].third_start = first;
                self.program.nodes[node as usize].third_end = last;
            }
        }
        match self.peek().kind {
            TokenKind::Semi => {
                self.bump();
            }
            TokenKind::Newline => {}
            TokenKind::Eof => return self.unfinished(),
            _ => return self.fail(ParseError::Syntax),
        }
        self.skip_newlines()?;
        self.expect_word(b"do")?;
        let body = self.parse_list(Stop::Done)?;
        self.program.nodes[node as usize].child = body;
        let end = self.expect_word(b"done")?.end;
        self.program.nodes[node as usize].end = end as u16;
        Ok(node)
    }

    fn parse_arithmetic(&mut self) -> PResult<u16> {
        let (start, end) = self.parse_arithmetic_inner()?;
        let node = self.push(NodeKind::Arithmetic)?;
        self.program.nodes[node as usize].start = start as u16;
        self.program.nodes[node as usize].end = end as u16;
        Ok(node)
    }

    fn parse_arithmetic_inner(&mut self) -> PResult<(usize, usize)> {
        self.expect_kind(TokenKind::LParen)?;
        self.expect_kind(TokenKind::LParen)?;
        let start = self.lexer.pos;
        let (end, after) = self.scan_arithmetic(start)?;
        self.lexer.pos = after;
        self.cached = false;
        Ok((start, end))
    }

    fn scan_arithmetic(&mut self, start: usize) -> PResult<(usize, usize)> {
        let mut pos = start;
        let mut depth = 1usize;
        let mut quote = 0u8;
        while pos < self.source.len() {
            let byte = self.source[pos];
            if quote != 0 {
                if byte == b'\\' && quote != b'\'' {
                    pos += 1;
                    if pos == self.source.len() {
                        return self.unfinished();
                    }
                    pos += 1;
                } else if byte == quote {
                    quote = 0;
                    pos += 1;
                } else {
                    pos += 1;
                }
                continue;
            }
            match byte {
                b'\\' => {
                    pos += 1;
                    if pos == self.source.len() {
                        return self.unfinished();
                    }
                    pos += 1;
                }
                b'\'' | b'"' | b'`' => {
                    quote = byte;
                    pos += 1;
                }
                b'(' => {
                    depth += 1;
                    if depth > MAX_DEPTH {
                        return self.fail(ParseError::TooDeep);
                    }
                    pos += 1;
                }
                b')' if depth > 1 => {
                    depth -= 1;
                    pos += 1;
                }
                b')' if self.source.get(pos + 1) == Some(&b')') => return Ok((pos, pos + 2)),
                _ => pos += 1,
            }
        }
        self.unfinished()
    }

    fn parse_case(&mut self) -> PResult<u16> {
        let open = self.expect_word(b"case")?;
        let node = self.push(NodeKind::Case)?;
        self.program.nodes[node as usize].start = open.start as u16;
        let word = self.expect_any_word()?;
        self.program.nodes[node as usize].aux_start = word.start as u16;
        self.program.nodes[node as usize].aux_end = word.end as u16;
        self.skip_newlines()?;
        self.expect_word(b"in")?;
        self.skip_newlines()?;
        let mut head = NONE;
        let mut tail = NONE;
        loop {
            if self.at_word(b"esac") {
                let end = self.bump().end;
                self.program.nodes[node as usize].end = end as u16;
                self.program.nodes[node as usize].child = head;
                return Ok(node);
            }
            if self.peek().kind == TokenKind::Eof {
                return self.unfinished();
            }
            let arm = self.parse_case_arm()?;
            self.append(&mut head, &mut tail, arm);
            self.skip_newlines()?;
        }
    }

    fn parse_case_arm(&mut self) -> PResult<u16> {
        let node = self.push(NodeKind::CaseArm)?;
        let mut need_pattern = true;
        let mut start = NONE;
        let mut end = NONE;
        if self.peek().kind == TokenKind::LParen {
            self.bump();
            self.skip_newlines()?;
        }
        loop {
            self.skip_newlines()?;
            let token = self.peek();
            match token.kind {
                TokenKind::Word => {
                    if !need_pattern {
                        return self.fail(ParseError::Syntax);
                    }
                    if start == NONE {
                        start = token.start as u16;
                    }
                    end = token.end as u16;
                    need_pattern = false;
                    self.bump();
                }
                TokenKind::Pipe => {
                    if need_pattern {
                        return self.fail(ParseError::Syntax);
                    }
                    need_pattern = true;
                    self.bump();
                }
                TokenKind::RParen => {
                    if need_pattern || start == NONE {
                        return self.fail(ParseError::Syntax);
                    }
                    self.bump();
                    break;
                }
                TokenKind::Eof => return self.unfinished(),
                _ => return self.fail(ParseError::Syntax),
            }
        }
        self.program.nodes[node as usize].start = start;
        self.program.nodes[node as usize].end = end;
        let body = self.parse_list(Stop::Arm)?;
        self.program.nodes[node as usize].child = body;
        if self.peek().kind != TokenKind::SemiSemi {
            if self.peek().kind == TokenKind::Eof {
                return self.unfinished();
            }
            return self.fail(ParseError::Syntax);
        }
        self.bump();
        Ok(node)
    }

    fn parse_function(&mut self) -> PResult<u16> {
        let open = self.expect_word(b"function")?;
        let name = self.expect_any_word()?;
        if self.peek().kind == TokenKind::LParen {
            self.bump();
            self.expect_kind(TokenKind::RParen)?;
        }
        self.skip_newlines()?;
        let brace = self.expect_word(b"{")?;
        let node = self.parse_group(
            brace,
            NodeKind::Function,
            name.start as u16,
            name.end as u16,
        )?;
        self.program.nodes[node as usize].start = open.start as u16;
        Ok(node)
    }

    fn parse_name_function(&mut self, name: Token) -> PResult<u16> {
        self.expect_kind(TokenKind::LParen)?;
        self.expect_kind(TokenKind::RParen)?;
        self.skip_newlines()?;
        let brace = self.expect_word(b"{")?;
        let node = self.parse_group(
            brace,
            NodeKind::Function,
            name.start as u16,
            name.end as u16,
        )?;
        self.program.nodes[node as usize].start = name.start as u16;
        Ok(node)
    }

    fn parse_group(&mut self, open: Token, kind: NodeKind, start: u16, end: u16) -> PResult<u16> {
        let node = self.push(kind)?;
        self.program.nodes[node as usize].start = open.start as u16;
        self.program.nodes[node as usize].aux_start = start;
        self.program.nodes[node as usize].aux_end = end;
        let body = self.parse_list(Stop::Brace)?;
        self.program.nodes[node as usize].child = body;
        let close = self.expect_word(b"}")?;
        self.program.nodes[node as usize].end = close.end as u16;
        self.program.nodes[node as usize].third_start = open.end as u16;
        self.program.nodes[node as usize].third_end = close.start as u16;
        Ok(node)
    }
}

pub fn parse(source: &[u8]) -> Program {
    if source.len() > MAX_SOURCE_LENGTH {
        let mut program = Program::empty();
        program.error = ParseError::TooLarge;
        return program;
    }
    let mut parser = Parser::new(source);
    let result = parser.parse_list(Stop::Top);
    let lexer_incomplete = parser.lexer.incomplete;
    let mut program = parser.program;
    match result {
        Ok(root) => program.root = root,
        Err(()) if program.error == ParseError::None => program.incomplete = true,
        Err(()) => {}
    }
    program.incomplete |= lexer_incomplete;
    program.source[..source.len()].copy_from_slice(source);
    program.source_length = source.len();
    program
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text<'a>(source: &'a [u8], node: &Node) -> &'a [u8] {
        &source[node.start as usize..node.end as usize]
    }

    fn aux_text<'a>(source: &'a [u8], node: &Node) -> &'a [u8] {
        &source[node.aux_start as usize..node.aux_end as usize]
    }

    fn third_text<'a>(source: &'a [u8], node: &Node) -> &'a [u8] {
        &source[node.third_start as usize..node.third_end as usize]
    }

    fn complete(source: &[u8]) -> Program {
        let program = parse(source);
        assert!(program.is_complete(), "{program:?}");
        program
    }

    #[test]
    fn simple_list_and_redirections() {
        let source = b"echo one; printf \"two three\" >out 2>&1\nls -l; &>all echo redirected";
        let program = complete(source);
        let first = program.node(program.root).unwrap();
        assert_eq!(first.kind, NodeKind::Simple);
        assert_eq!(text(source, first), b"echo one");
        let second = program.node(first.next).unwrap();
        assert_eq!(text(source, second), b"printf \"two three\" >out 2>&1");
        let third = program.node(second.next).unwrap();
        assert_eq!(text(source, third), b"ls -l");
        let fourth = program.node(third.next).unwrap();
        assert_eq!(text(source, fourth), b"&>all echo redirected");
        assert_eq!(fourth.next, u16::MAX);
    }

    #[test]
    fn quotes_escapes_and_command_position() {
        let source = b"echo \"if; then\" foo\\;bar\necho if\n\"if\" quoted";
        let program = complete(source);
        let first = program.node(program.root).unwrap();
        assert_eq!(first.kind, NodeKind::Simple);
        assert_eq!(text(source, first), b"echo \"if; then\" foo\\;bar");
        let second = program.node(first.next).unwrap();
        assert_eq!(second.kind, NodeKind::Simple);
        assert_eq!(text(source, second), b"echo if");
        let third = program.node(second.next).unwrap();
        assert_eq!(third.kind, NodeKind::Simple);
        assert_eq!(text(source, third), b"\"if\" quoted");
    }

    #[test]
    fn if_elif_else() {
        let source =
            b"if test -x /x; then echo yes; elif test -y /y; then echo maybe; else echo no; fi";
        let program = complete(source);
        let root = program.node(program.root).unwrap();
        assert_eq!(root.kind, NodeKind::If);
        assert_eq!(
            text(source, program.node(root.child).unwrap()),
            b"test -x /x"
        );
        assert_eq!(text(source, program.node(root.aux).unwrap()), b"echo yes");
        let elif = program.node(root.third).unwrap();
        assert_eq!(elif.kind, NodeKind::If);
        assert_eq!(
            text(source, program.node(elif.child).unwrap()),
            b"test -y /y"
        );
        assert_eq!(text(source, program.node(elif.aux).unwrap()), b"echo maybe");
        assert_eq!(text(source, program.node(elif.third).unwrap()), b"echo no");
    }

    #[test]
    fn while_and_until() {
        for source in [
            b"while read x; do echo \"$x\"; done".as_slice(),
            b"until false; do break; done".as_slice(),
        ] {
            let program = complete(source);
            let root = program.node(program.root).unwrap();
            assert!(matches!(root.kind, NodeKind::While | NodeKind::Until));
            assert_eq!(program.node(root.child).unwrap().kind, NodeKind::Simple);
            assert_eq!(program.node(root.aux).unwrap().kind, NodeKind::Simple);
        }
    }

    #[test]
    fn for_select_and_c_style() {
        let source = b"for x in a \"b c\"; do echo $x; done\nfor y; do :; done\nselect z in one two; do :; done\nfor ((i=0; i<3; i++)); do echo $i; done";
        let program = complete(source);
        let first = program.node(program.root).unwrap();
        assert_eq!(first.kind, NodeKind::For);
        assert_eq!(aux_text(source, first), b"x");
        assert_eq!(third_text(source, first), b"a \"b c\"");
        assert_eq!(program.node(first.child).unwrap().kind, NodeKind::Simple);
        let second = program.node(first.next).unwrap();
        assert_eq!(aux_text(source, second), b"y");
        assert!(third_text(source, second).is_empty());
        let third = program.node(second.next).unwrap();
        assert_eq!(third.kind, NodeKind::Select);
        assert_eq!(third_text(source, third), b"one two");
        let fourth = program.node(third.next).unwrap();
        assert_eq!(fourth.kind, NodeKind::For);
        assert!(aux_text(source, fourth).is_empty());
        assert_eq!(third_text(source, fourth), b"i=0; i<3; i++");
    }

    #[test]
    fn case_arms() {
        let source = b"case $x in a|b) echo hit ;; *) echo miss ;; esac";
        let program = complete(source);
        let root = program.node(program.root).unwrap();
        assert_eq!(root.kind, NodeKind::Case);
        assert_eq!(aux_text(source, root), b"$x");
        let first = program.node(root.child).unwrap();
        assert_eq!(first.kind, NodeKind::CaseArm);
        assert_eq!(text(source, first), b"a|b");
        assert_eq!(
            text(source, program.node(first.child).unwrap()),
            b"echo hit"
        );
        let second = program.node(first.next).unwrap();
        assert_eq!(second.kind, NodeKind::CaseArm);
        assert_eq!(text(source, second), b"*");
        assert_eq!(second.next, u16::MAX);
    }

    #[test]
    fn functions_and_groups() {
        let source = b"function greet { echo hi; }\nfoo ( ) { echo bye; }\n{ echo group; }";
        let program = complete(source);
        let first = program.node(program.root).unwrap();
        assert_eq!(first.kind, NodeKind::Function);
        assert_eq!(aux_text(source, first), b"greet");
        assert_eq!(text(source, program.node(first.child).unwrap()), b"echo hi");
        let second = program.node(first.next).unwrap();
        assert_eq!(second.kind, NodeKind::Function);
        assert_eq!(aux_text(source, second), b"foo");
        let third = program.node(second.next).unwrap();
        assert_eq!(third.kind, NodeKind::Group);
        assert_eq!(
            text(source, program.node(third.child).unwrap()),
            b"echo group"
        );
    }

    #[test]
    fn arithmetic_and_pipeline_and_or() {
        let source = b"((1 + (2 * 3)))";
        let program = complete(source);
        let arithmetic = program.node(program.root).unwrap();
        assert_eq!(arithmetic.kind, NodeKind::Arithmetic);
        assert_eq!(text(source, arithmetic), b"1 + (2 * 3)");

        let source = b"! false | ! cat && echo ok || printf no";
        let program = complete(source);
        let or = program.node(program.root).unwrap();
        assert_eq!(or.kind, NodeKind::Or);
        let and = program.node(or.child).unwrap();
        assert_eq!(and.kind, NodeKind::And);
        let not = program.node(and.child).unwrap();
        assert_eq!(not.kind, NodeKind::Not);
        let pipeline = program.node(not.child).unwrap();
        assert_eq!(pipeline.kind, NodeKind::Pipeline);
        let false_command = program.node(pipeline.child).unwrap();
        assert_eq!(text(source, false_command), b"false");
        let cat = program.node(false_command.next).unwrap();
        assert_eq!(cat.kind, NodeKind::Not);
        assert_eq!(text(source, program.node(cat.child).unwrap()), b"cat");
        assert_eq!(text(source, program.node(and.aux).unwrap()), b"echo ok");
        assert_eq!(text(source, program.node(or.aux).unwrap()), b"printf no");
    }

    #[test]
    fn incomplete_input() {
        for source in [
            b"echo 'open".as_slice(),
            b"if true".as_slice(),
            b"if true; then echo".as_slice(),
            b"while true; do echo".as_slice(),
            b"for x in a".as_slice(),
            b"case x in a) echo".as_slice(),
            b"function f {".as_slice(),
            b"((1 + 2)".as_slice(),
            b"{ echo".as_slice(),
            b"echo \\".as_slice(),
            b"a &&".as_slice(),
            b"a |".as_slice(),
        ] {
            let program = parse(source);
            assert_eq!(program.error, ParseError::None, "{source:?}");
            assert!(program.incomplete, "{source:?}");
            assert!(!program.is_complete(), "{source:?}");
        }
    }

    #[test]
    fn syntax_errors() {
        for source in [
            b"echo &".as_slice(),
            b"if true; else echo; fi".as_slice(),
            b"if then :; fi".as_slice(),
            b"while do :; done".as_slice(),
            b"case x in a) echo; esac".as_slice(),
            b"a && && b".as_slice(),
            b"echo )".as_slice(),
            b";;".as_slice(),
        ] {
            let program = parse(source);
            assert_eq!(program.error, ParseError::Syntax, "{source:?}");
            assert!(!program.is_complete(), "{source:?}");
        }
    }

    #[test]
    fn source_node_and_depth_limits() {
        let program = parse(&[b'x'; MAX_SOURCE_LENGTH + 1]);
        assert_eq!(program.error, ParseError::TooLarge);

        let mut source = [b'x'; 1024];
        for index in (0..900).step_by(2) {
            source[index + 1] = b';';
        }
        let program = parse(&source[..900]);
        assert_eq!(program.error, ParseError::TooLarge);
        assert_eq!(program.count, MAX_NODES);

        let mut source = [b' '; 1024];
        for index in 0..80 {
            source[index * 5] = b'{';
            source[index * 5 + 2] = b'x';
            source[index * 5 + 3] = b';';
        }
        for index in 0..80 {
            source[400 + index * 2] = b'}';
        }
        let program = parse(&source[..560]);
        assert_eq!(program.error, ParseError::TooDeep);
    }

    #[test]
    fn node_lookup_and_empty_program() {
        let program = complete(b" \n\t");
        assert_eq!(program.count, 0);
        assert_eq!(program.root, u16::MAX);
        assert!(program.node(u16::MAX).is_none());
        assert!(program.node(0).is_none());
    }
}
