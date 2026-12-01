#lang racket/base
;; Time (Emacs Lisp Reference Manual, "System Interface": "Time of Day", "Time Zone
;; Rules", "Time Conversion", "Time Parsing", "Time Calculations").
;;
;; A Lisp timestamp is read in every documented form (nil for now, an integer, a float,
;; (HIGH LOW USEC PSEC), (TICKS . HZ)) and held as exact seconds. A time zone is nil or
;; `wall' (local), t or "UTC" (UTC), an offset in seconds east of UTC, (OFFSET ABBR), or a
;; POSIX TZ string ("EST5", "JST-9", "CST6CDT,M3.2.0,M11.1.0"), or a name in the system's
;; time zone database ("Europe/Berlin", read from /usr/share/zoneinfo). Local time is the
;; TZ environment variable's zone when it is set (`set-time-zone-rule' sets it), else the
;; system's.

(require racket/math
         racket/list
         racket/string
         "core.rkt")

(provide (protect-out time->seconds))

;; ---------------------------------------------------------------------------------------------
;; Timestamps

(define (now-seconds) (/ (inexact->exact (floor (* (current-inexact-milliseconds) 1000))) 1000000))

(define (time->seconds t)
  (cond
    [(null? t) (now-seconds)]
    [(exact-integer? t) t]
    [(flonum? t)
     (unless (and (not (nan? t)) (not (infinite? t))) (signal 'overflow-error (list t)))
     (inexact->exact t)]
    [(and (pair? t) (exact-integer? (car t)) (exact-integer? (cdr t)) (> (cdr t) 0))
     (/ (car t) (cdr t))]
    [(and (pair? t) (exact-integer? (car t)))
     (define parts (list-copy* t))
     (define (part i) (if (> (length parts) i) (list-ref parts i) 0))
     (for ([p (in-list parts)]) (unless (exact-integer? p) (signal 'error (list "Invalid time specification"))))
     (+ (* (part 0) 65536) (part 1) (/ (part 2) 1000000) (/ (part 3) 1000000000000))]
    [else (signal 'error (list "Invalid time specification"))]))

;; Seconds as (HIGH LOW USEC PSEC).
(define (seconds->list s)
  (define whole (floor s))
  (define frac (- s whole))
  (define psec-total (floor (* frac 1000000000000)))
  (list (quotient whole 65536) (modulo whole 65536)
        (quotient psec-total 1000000) (modulo psec-total 1000000)))

(define (seconds->ticks s)
  (define d (denominator s))
  ;; Emacs's resolution is at most a picosecond; keep exact fractions with a power-of-ten HZ.
  (define hz (let loop ([hz 1]) (if (or (zero? (modulo (* hz s) 1)) (>= hz 1000000000000)) hz (loop (* hz 10)))))
  (if (= d 1) (cons s 1) (cons (floor (* s hz)) hz)))

(define (convert s form)
  (cond
    [(or (null? form) (eq? form 'list)) (seconds->list s)]
    [(eq? form 'integer) (floor s)]
    [(eq? form 't) (seconds->ticks s)]
    [(and (exact-integer? form) (> form 0)) (cons (floor (* s form)) form)]
    [else (signal 'error (list "Invalid time form" form))]))

(defprim (current-time) (seconds->list (now-seconds)))
(defprim (float-time [t '()]) (exact->inexact (time->seconds t)))
(defprim (time-convert t [form '()])
  (if (and (null? t) (null? form)) (seconds->list (now-seconds)) (convert (time->seconds t) form)))
(defprim (time-add a b)
  (define s (+ (time->seconds a) (time->seconds b)))
  (if (or (flonum? a) (flonum? b)) (exact->inexact s) (seconds->list s)))
(defprim (time-subtract a b)
  (define s (- (time->seconds a) (time->seconds b)))
  (if (or (flonum? a) (flonum? b)) (exact->inexact s) (seconds->list s)))
(defprim (time-less-p a b) (bool (< (time->seconds a) (time->seconds b))))
(defprim (time-equal-p a b)
  (bool (or (and (null? a) (null? b)) (= (time->seconds a) (time->seconds b)))))
(defprim (time-since t) (seconds->list (- (now-seconds) (time->seconds t))))
(defprim (time-to-seconds [t '()]) (exact->inexact (time->seconds t)))
(defprim (seconds-to-time s) (seconds->list (time->seconds s)))
(defprim (time-to-days t)
  (define-values (y m d) (civil-of (floor (/ (time->seconds t) 86400))))
  (+ (days-from-civil y m d) 719163))
(defprim (sleep-for seconds [millis 0])
  (sleep (+ seconds (/ (if (number? millis) millis 0) 1000.0)))
  '())

;; ---------------------------------------------------------------------------------------------
;; Calendar arithmetic (proleptic Gregorian; days counted from 1970-01-01)

(define (days-from-civil y m d)
  (define y* (if (<= m 2) (- y 1) y))
  (define era (floor (/ y* 400)))
  (define yoe (- y* (* era 400)))
  (define mp (modulo (+ m 9) 12))
  (define doy (+ (quotient (+ (* 153 mp) 2) 5) (- d 1)))
  (define doe (+ (* yoe 365) (quotient yoe 4) (- (quotient yoe 100)) doy))
  (+ (* era 146097) doe -719468))

(define (civil-of days)
  (define z (+ days 719468))
  (define era (floor (/ z 146097)))
  (define doe (- z (* era 146097)))
  (define yoe (quotient (- doe (quotient doe 1460) (- (quotient doe 36524)) (quotient doe 146096)) 365))
  (define doy (- doe (- (+ (* 365 yoe) (quotient yoe 4)) (quotient yoe 100))))
  (define mp (quotient (+ (* 5 doy) 2) 153))
  (define d (+ (- doy (quotient (+ (* 153 mp) 2) 5)) 1))
  (define m (if (< mp 10) (+ mp 3) (- mp 9)))
  (values (+ yoe (* era 400) (if (<= m 2) 1 0)) m d))

(define (leap-year? y) (and (zero? (modulo y 4)) (or (not (zero? (modulo y 100))) (zero? (modulo y 400)))))
(define (days-in-month y m)
  (case m [(1 3 5 7 8 10 12) 31] [(4 6 9 11) 30] [else (if (leap-year? y) 29 28)]))

(defprim (date-leap-year-p y) (bool (leap-year? y)))
(defprim (date-days-in-month y m)
  (unless (<= 1 m 12) (signal 'error (list (format "Month ~a is invalid" m))))
  (days-in-month y m))
(defprim (time-to-day-in-year t)
  (define-values (y m d) (civil-of (floor (/ (time->seconds t) 86400))))
  (+ (- (days-from-civil y m d) (days-from-civil y 1 1)) 1))
(defprim (date-ordinal-to-time year ordinal)
  ;; A decoded time with only the date set.
  (define-values (y m d) (civil-of (+ (days-from-civil year 1 1) (- ordinal 1))))
  (list '() '() '() d m y '() '() '()))

;; ---------------------------------------------------------------------------------------------
;; Zones

;; A zone resolved for an instant: (values offset-seconds abbreviation dst?).
(define (zone-at zone secs)
  (cond
    [(or (eq? zone 't) (equal? zone "UTC") (equal? zone "UTC0") (equal? zone "GMT")) (values 0 "UTC" #f)]
    [(exact-integer? zone) (values zone (offset-abbr zone) #f)]
    [(and (pair? zone) (exact-integer? (car zone)))
     (values (car zone) (if (and (pair? (cdr zone)) (string? (cadr zone))) (cadr zone) (offset-abbr (car zone))) #f)]
    [(and (string? zone) (named-zone zone)) => (lambda (z) (z secs))]
    [(or (null? zone) (eq? zone 'wall) (string? zone))
     (define tz (getenv "TZ"))
     (define z (and tz (not (string=? tz "")) (named-zone tz)))
     (if z
         (z secs)
         (let ([d (seconds->date (floor secs) #t)])
           (values (date-time-zone-offset d) (date*-time-zone-name d) (date-dst? d))))]
    [else (signal 'error (list "Invalid time zone specification" zone))]))

;; Named and POSIX zones: (TZDIR . name) -> (secs -> (values offset abbr dst?)), or #f. The
;; `TZDIR` the caller's environment holds is part of the key, so that a zone read through a
;; directory a guarded package set is that package's, and every principal naming a zone with
;; the system's database gets the system's (spec/lisp/elisp-lite.md#R117). At most
;; `max-zones` are kept; past that the cache starts again.
(define zone-cache (make-hash))
(define max-zones 1024)
(define (named-zone name)
  (define key (cons (getenv "TZDIR") name))
  (or (hash-ref zone-cache key #f)
      (let ([zone (or (posix-zone (if (string-prefix? name ":") (substring name 1) name))
                      (tzif-zone name))])
        (when (>= (hash-count zone-cache) max-zones)
          (hash-clear! zone-cache))
        (hash-set! zone-cache key zone)
        zone)))

;; POSIX TZ: STD OFFSET [DST [OFFSET] [,START[/TIME],END[/TIME]]], rules as Mm.w.d.
(define posix-rx
  #px"^([A-Za-z]{3,}|<[^>]+>)([+-]?[0-9]{1,2}(?::[0-9]{2}){0,2})(?:([A-Za-z]{3,}|<[^>]+>)([+-]?[0-9]{1,2}(?::[0-9]{2}){0,2})?(?:,(M[0-9]{1,2}\\.[0-9]\\.[0-9](?:/[+-]?[0-9]+(?::[0-9]{2}){0,2})?),(M[0-9]{1,2}\\.[0-9]\\.[0-9](?:/[+-]?[0-9]+(?::[0-9]{2}){0,2})?))?)?$")

(define (hms->seconds s)
  (define neg? (string-prefix? s "-"))
  (define parts (map string->number (string-split (string-trim s #px"[+-]") ":")))
  (define v (+ (* 3600 (car parts)) (* 60 (if (> (length parts) 1) (cadr parts) 0))
               (if (> (length parts) 2) (caddr parts) 0)))
  (if neg? (- v) v))

;; The instant (UTC seconds) a rule Mm.w.d[/time] starts in YEAR, given the offset in force.
(define (rule-instant rule year off)
  (define m (regexp-match #px"^M([0-9]+)\\.([0-9])\\.([0-9])(?:/(.*))?$" rule))
  (define mon (string->number (cadr m)))
  (define week (string->number (caddr m)))
  (define wday (string->number (cadddr m)))
  (define time (if (list-ref m 4) (hms->seconds (list-ref m 4)) 7200))
  (define first (days-from-civil year mon 1))
  (define first-dow (modulo (+ first 4) 7))
  (define day1 (+ first (modulo (- wday first-dow) 7)))
  (define day (let loop ([d (+ day1 (* 7 (- week 1)))])
                (if (>= d (+ first (days-in-month year mon))) (loop (- d 7)) d)))
  (- (+ (* day 86400) time) off))

(define (posix-zone s)
  (define m (regexp-match posix-rx s))
  (and m
       (let* ([std (string-trim (list-ref m 1) #px"[<>]")]
              [std-off (- (hms->seconds (list-ref m 2)))]
              [dst (and (list-ref m 3) (string-trim (list-ref m 3) #px"[<>]"))]
              [dst-off (if (list-ref m 4) (- (hms->seconds (list-ref m 4))) (+ std-off 3600))]
              [start (or (list-ref m 5) "M3.2.0")]
              [end (or (list-ref m 6) "M11.1.0")])
         (if (not dst)
             (lambda (secs) (values std-off std #f))
             (lambda (secs)
               (define-values (y _m _d) (civil-of (floor (/ (+ secs std-off) 86400))))
               (define on (rule-instant start y std-off))
               (define off (rule-instant end y dst-off))
               (define in-dst? (if (< on off) (and (>= secs on) (< secs off)) (or (>= secs on) (< secs off))))
               (if in-dst? (values dst-off dst #t) (values std-off std #f)))))))

;; A TZif file of the system's database (RFC 8536): transitions, their types, and the
;; footer's POSIX rule for instants after the last one.
(define zoneinfo-dirs '("/usr/share/zoneinfo" "/usr/lib/zoneinfo" "/usr/share/lib/zoneinfo"))
;; The runtime's own security guard, as this module was instantiated under it. The system's
;; zone database is public, read-only data, so it is read under this guard and not the
;; guard of the guarded package whose code names a zone (decision 0120): a zone name means
;; the same in every package. Only the fixed system directories are read so, and only a
;; name of plain segments (no `..`, no leading `/`); `TZDIR`, which a package can set, is
;; read under the caller's own guard.
(define runtime-guard (current-security-guard))
(define (read-tzif p)
  (and (file-exists? p)
       (with-handlers ([exn:fail? (lambda (e) #f)])
         (parse-tzif (call-with-input-file p (lambda (in) (read-bytes 1000000 in)))))))
(define (tzif-zone name)
  (and (regexp-match? #px"^[A-Za-z0-9_+-]+(?:/[A-Za-z0-9_+-]+)*$" name)
       (or (let ([d (getenv "TZDIR")])
             (and d (with-handlers ([exn:fail? (lambda (e) #f)]) (read-tzif (build-path d name)))))
           (parameterize ([current-security-guard runtime-guard])
             (for/or ([dir (in-list zoneinfo-dirs)])
               (read-tzif (build-path dir name)))))))

(define (u32 b i) (integer-bytes->integer b #f #t i (+ i 4)))
(define (s32 b i) (integer-bytes->integer b #t #t i (+ i 4)))
(define (s64 b i) (integer-bytes->integer b #t #t i (+ i 8)))

(define (parse-tzif b)
  (unless (equal? (subbytes b 0 4) #"TZif") (error 'tzif "not a TZif file"))
  (define version (bytes-ref b 4))
  (define (counts at) (for/list ([k (in-range 6)]) (u32 b (+ at 20 (* 4 k)))))
  (define-values (isut isstd leap timecnt typecnt charcnt) (apply values (counts 0)))
  (define v1-size (+ (* timecnt 4) timecnt (* typecnt 6) charcnt (* leap 8) isstd isut))
  ;; Version 2 and later repeat the data with 64-bit times after the first block.
  (define-values (base tsize cnts)
    (if (>= version (char->integer #\2))
        (let ([at (+ 44 v1-size)]) (values (+ at 44) 8 (counts at)))
        (values 44 4 (counts 0))))
  (define-values (isut2 isstd2 leap2 timecnt2 typecnt2 charcnt2) (apply values cnts))
  (define times (for/vector ([k (in-range timecnt2)])
                  (if (= tsize 8) (s64 b (+ base (* 8 k))) (s32 b (+ base (* 4 k))))))
  (define idx-at (+ base (* tsize timecnt2)))
  (define indices (for/vector ([k (in-range timecnt2)]) (bytes-ref b (+ idx-at k))))
  (define types-at (+ idx-at timecnt2))
  (define chars-at (+ types-at (* 6 typecnt2)))
  (define (abbr-at i)
    (let loop ([j (+ chars-at i)])
      (if (zero? (bytes-ref b j)) (bytes->string/latin-1 (subbytes b (+ chars-at i) j)) (loop (add1 j)))))
  (define types (for/vector ([k (in-range typecnt2)])
                  (define at (+ types-at (* 6 k)))
                  (list (s32 b at) (abbr-at (bytes-ref b (+ at 5))) (= 1 (bytes-ref b (+ at 4))))))
  (define footer-at (+ chars-at charcnt2 (* leap2 (+ tsize 4)) isstd2 isut2))
  (define footer
    (and (>= version (char->integer #\2)) (< footer-at (bytes-length b))
         (let ([m (regexp-match #px#"^\n([^\n]*)\n" b footer-at)])
           (and m (posix-zone (bytes->string/latin-1 (cadr m)))))))
  (define first-std (or (for/first ([t (in-vector types)] #:unless (caddr t)) t) (vector-ref types 0)))
  (lambda (secs)
    (define s (floor secs))
    (define n (vector-length times))
    (cond
      [(or (zero? n) (< s (vector-ref times 0))) (apply values first-std)]
      [(and footer (>= s (vector-ref times (sub1 n)))) (footer s)]
      [else
       ;; The last transition at or before s.
       (let loop ([lo 0] [hi (sub1 n)])
         (if (= lo hi)
             (apply values (vector-ref types (vector-ref indices lo)))
             (let ([mid (quotient (+ lo hi 1) 2)])
               (if (<= (vector-ref times mid) s) (loop mid hi) (loop lo (sub1 mid))))))])))

(defprim (set-time-zone-rule tz)
  (cond [(null? tz) (putenv "TZ" "")]
        [(eq? tz 't) (putenv "TZ" "UTC0")]
        [(string? tz) (putenv "TZ" tz)]
        [(exact-integer? tz) (putenv "TZ" (format "<~a>~a" (offset-abbr tz) (- (quotient tz 3600))))]
        [else (signal 'error (list "Invalid time zone specification" tz))])
  '())

(define (offset-abbr off)
  (define a (abs off))
  (define h (quotient a 3600))
  (define mi (quotient (remainder a 3600) 60))
  (string-append (if (< off 0) "-" "+") (pad2 h) (if (zero? mi) "" (pad2 mi))))

(define (pad2 n) (if (< n 10) (format "0~a" n) (number->string n)))

(defprim (current-time-zone [t '()] [zone '()])
  (define-values (off abbr _dst) (zone-at zone (time->seconds t)))
  (list off abbr))

;; ---------------------------------------------------------------------------------------------
;; Decoding and encoding

;; (SEC MIN HOUR DAY MON YEAR DOW DST UTCOFF), SEC per FORM.
(define (decode secs zone [form '()])
  (define-values (off abbr dst?) (zone-at zone secs))
  (define local (+ secs off))
  (define days (floor (/ local 86400)))
  (define sod (- local (* days 86400)))
  (define-values (y m d) (civil-of days))
  (define whole (floor sod))
  (define sec (- whole (* 60 (quotient whole 60))))
  (define frac (- sod whole))
  (list (cond [(or (null? form) (eq? form 'integer)) sec]
              [(eq? form 't) (if (zero? frac) sec (seconds->ticks (+ sec frac)))]
              [(exact-integer? form) (cons (floor (* (+ sec frac) form)) form)]
              [else sec])
        (quotient (remainder whole 3600) 60)
        (quotient whole 3600)
        d m y
        (modulo (+ days 4) 7)
        (if dst? 't '())
        off))

(defprim (decode-time [t '()] [zone '()] [form '()]) (decode (time->seconds t) zone form))

;; Seconds for the given fields, normalising ones out of range as Emacs does. DST is the
;; decoded time's flag: -1 (unknown) takes the zone's offset at that wall time; t or nil
;; says the wall time is in daylight saving or standard time.
(define (encode sec mi h d mo y zone [dst -1])
  (define mo0 (- mo 1))
  (define y* (+ y (floor (/ mo0 12))))
  (define mo* (+ (modulo mo0 12) 1))
  (define naive (+ (* 86400 (+ (days-from-civil y* mo* 1) (- d 1))) (* 3600 h) (* 60 mi) sec))
  (define (off-at t) (let-values ([(o _a _d) (zone-at zone t)]) o))
  (define t2 (- naive (off-at (- naive (off-at naive)))))
  (cond
    [(eqv? dst -1) t2]
    [else
     (define-values (o2 _a d2) (zone-at zone t2))
     (define has-dst?
       (let-values ([(_o1 _a1 jan) (zone-at zone (* 86400 (days-from-civil y* 1 15)))]
                    [(_o2 _a2 jul) (zone-at zone (* 86400 (days-from-civil y* 7 15)))])
         (or jan jul)))
     (if (or (not has-dst?) (eq? d2 (truthy? dst)))
         t2
         (- naive (+ o2 (if (truthy? dst) 3600 -3600))))]))

(define (field-seconds s)
  (cond [(exact-integer? s) s]
        [(flonum? s) (inexact->exact s)]
        [(pair? s) (time->seconds s)]
        [(null? s) 0]
        [else (signal 'wrong-type-argument (list 'numberp s))]))

(defprim (encode-time time . rest)
  (cond
    [(null? rest)
     ;; (encode-time (SEC MIN HOUR DAY MON YEAR IGNORED DST ZONE))
     (define parts (list-copy* time))
     (define (part i) (and (> (length parts) i) (list-ref parts i)))
     (for ([i (in-range 6)])
       (unless (and (part i) (or (number? (part i)) (pair? (part i))))
         (signal 'wrong-type-argument (list 'fixnump (part i)))))
     (define secs (encode (field-seconds (part 0)) (part 1) (part 2) (part 3) (part 4) (part 5)
                          (or (part 8) '()) (if (> (length parts) 7) (part 7) -1)))
     (if (exact-integer? (part 0)) (seconds->list secs) (convert secs 't))]
    [else
     ;; The obsolete form: (encode-time SEC MIN HOUR DAY MON YEAR &optional ... ZONE).
     (define args (cons time rest))
     (define zone (if (> (length args) 6) (last args) '()))
     (seconds->list (encode (field-seconds (list-ref args 0)) (list-ref args 1) (list-ref args 2)
                            (list-ref args 3) (list-ref args 4) (list-ref args 5) zone))]))

;; ---------------------------------------------------------------------------------------------
;; format-time-string

(define day-names '#("Sunday" "Monday" "Tuesday" "Wednesday" "Thursday" "Friday" "Saturday"))
(define month-names '#("January" "February" "March" "April" "May" "June" "July" "August"
                       "September" "October" "November" "December"))
(define (abbr3 s) (substring s 0 3))

;; ISO 8601 week-based year and week of the date.
(define (iso-week y m d)
  (define days (days-from-civil y m d))
  (define dow (let ([w (modulo (+ days 4) 7)]) (if (zero? w) 7 w)))  ; Monday 1 .. Sunday 7
  (define thursday (+ days (- 4 dow)))
  (define-values (ty _m _d) (civil-of thursday))
  (values ty (+ 1 (quotient (- thursday (days-from-civil ty 1 1)) 7))))

(define (format-time fmt secs zone)
  (define-values (off abbr dst?) (zone-at zone secs))
  (define dt (decode secs zone))
  (define sec (list-ref dt 0)) (define mi (list-ref dt 1)) (define h (list-ref dt 2))
  (define d (list-ref dt 3)) (define mo (list-ref dt 4)) (define y (list-ref dt 5))
  (define dow (list-ref dt 6))
  (define yday (+ 1 (- (days-from-civil y mo d) (days-from-civil y 1 1))))
  (define frac (- secs (floor secs)))
  (define out (open-output-string))
  (define n (string-length fmt))
  (let loop ([i 0])
    (when (< i n)
      (define c (string-ref fmt i))
      (cond
        [(and (char=? c #\%) (< (add1 i) n))
         ;; Flags, width, colons, then the conversion.
         (let scan ([j (add1 i)] [flags '()])
           (define fc (and (< j n) (string-ref fmt j)))
           (cond
             [(and fc (memv fc '(#\- #\_ #\0 #\^ #\#))) (scan (add1 j) (cons fc flags))]
             [else
              (define-values (width k)
                (let wl ([k j] [w #f])
                  (define ch (and (< k n) (string-ref fmt k)))
                  (if (and ch (char-numeric? ch))
                      (wl (add1 k) (+ (* 10 (or w 0)) (- (char->integer ch) 48)))
                      (values w k))))
              (define-values (colons k2)
                (let cl ([k k] [c 0]) (if (and (< k n) (char=? (string-ref fmt k) #\:)) (cl (add1 k) (add1 c)) (values c k))))
              (cond
                [(>= k2 n) (write-string (substring fmt i n) out) (loop n)]
                [else
                 (define conv (string-ref fmt k2))
                 (define (num v w [padc #\0])
                   (define pad (cond [(memv #\- flags) #f]
                                     [(memv #\_ flags) #\space]
                                     [(memv #\0 flags) #\0]
                                     [else padc]))
                   (define s (number->string (abs v)))
                   (define want (or width w))
                   (define body (if (and pad (< (string-length s) want))
                                    (string-append (make-string (- want (string-length s)) pad) s)
                                    s))
                   (if (< v 0) (string-append "-" body) body))
                 (define (text s)
                   (define s* (cond [(memv #\^ flags) (string-upcase s)]
                                    [(memv #\# flags) (if (string=? s (string-upcase s)) (string-downcase s) (string-upcase s))]
                                    [else s]))
                   (if (and width (< (string-length s*) width))
                       (string-append (make-string (- width (string-length s*)) (if (memv #\0 flags) #\0 #\space)) s*)
                       s*))
                 (define (sub f) (text (format-time f secs zone)))
                 (define h12 (let ([x (modulo h 12)]) (if (zero? x) 12 x)))
                 (define piece
                   (case conv
                     [(#\Y) (num y 1)]
                     [(#\y) (num (modulo y 100) 2)]
                     [(#\C) (num (floor (/ y 100)) 2)]
                     [(#\G) (let-values ([(iy _w) (iso-week y mo d)]) (num iy 1))]
                     [(#\g) (let-values ([(iy _w) (iso-week y mo d)]) (num (modulo iy 100) 2))]
                     [(#\V) (let-values ([(_y w) (iso-week y mo d)]) (num w 2))]
                     [(#\m) (num mo 2)]
                     [(#\d) (num d 2)]
                     [(#\e) (num d 2 #\space)]
                     [(#\H) (num h 2)]
                     [(#\k) (num h 2 #\space)]
                     [(#\I) (num h12 2)]
                     [(#\l) (num h12 2 #\space)]
                     [(#\M) (num mi 2)]
                     [(#\S) (num sec 2)]
                     [(#\N) (let* ([digits (or width 9)]
                                   [v (floor (* frac (expt 10 digits)))]
                                   [s (number->string v)])
                              (string-append (make-string (max 0 (- digits (string-length s))) #\0) s))]
                     [(#\p) (text (if (< h 12) "AM" "PM"))]
                     [(#\P) (text (if (< h 12) "am" "pm"))]
                     [(#\A) (text (vector-ref day-names dow))]
                     [(#\a) (text (abbr3 (vector-ref day-names dow)))]
                     [(#\B) (text (vector-ref month-names (- mo 1)))]
                     [(#\b #\h) (text (abbr3 (vector-ref month-names (- mo 1))))]
                     [(#\j) (num yday 3)]
                     [(#\u) (num (if (zero? dow) 7 dow) 1)]
                     [(#\w) (num dow 1)]
                     [(#\U) (num (quotient (+ yday 6 (- dow)) 7) 2)]
                     [(#\W) (num (quotient (+ yday 6 (- (modulo (+ dow 6) 7))) 7) 2)]
                     [(#\q) (num (+ 1 (quotient (- mo 1) 3)) 1)]
                     [(#\s) (num (floor secs) 1)]
                     [(#\Z) (text abbr)]
                     [(#\z)
                      (define a (abs off))
                      (define hh (quotient a 3600))
                      (define mm (quotient (remainder a 3600) 60))
                      (define ss (remainder a 60))
                      (define sign (if (< off 0) "-" "+"))
                      (text
                       (case colons
                         [(0) (string-append sign (pad2 hh) (pad2 mm))]
                         [(1) (string-append sign (pad2 hh) ":" (pad2 mm))]
                         [(2) (string-append sign (pad2 hh) ":" (pad2 mm) ":" (pad2 ss))]
                         [else (string-append sign (pad2 hh)
                                              (if (and (zero? mm) (zero? ss)) ""
                                                  (string-append ":" (pad2 mm)
                                                                 (if (zero? ss) "" (string-append ":" (pad2 ss))))))]))]
                     [(#\c) (sub "%a %b %e %H:%M:%S %Y")]
                     [(#\x #\D) (sub "%m/%d/%y")]
                     [(#\X #\T) (sub "%H:%M:%S")]
                     [(#\F) (sub "%Y-%m-%d")]
                     [(#\R) (sub "%H:%M")]
                     [(#\r) (sub "%I:%M:%S %p")]
                     [(#\n) "\n"]
                     [(#\t) "\t"]
                     [(#\%) "%"]
                     [else (substring fmt i (add1 k2))]))
                 (write-string piece out)
                 (loop (add1 k2))])]))]
        [else (write-char c out) (loop (add1 i))])))
  (get-output-string out))

(defprim (format-time-string fmt [t '()] [zone '()])
  (unless (string? fmt) (wrong-type 'stringp fmt))
  (format-time fmt (time->seconds t) zone))

(defprim (current-time-string [t '()] [zone '()])
  (format-time "%a %b %e %H:%M:%S %Y" (time->seconds t) zone))

;; ---------------------------------------------------------------------------------------------
;; Parsing: ISO 8601 first, then the looser forms parse-time-string has always read (a
;; weekday, a month name, a day, a year, HH:MM[:SS], am/pm, a zone), in any order.

(define zone-names
  (hash "utc" 0 "ut" 0 "gmt" 0 "z" 0 "est" -18000 "edt" -14400 "cst" -21600 "cdt" -18000
        "mst" -25200 "mdt" -21600 "pst" -28800 "pdt" -25200))

(define (iso8601 s)
  (define m (regexp-match #px"^([+-]?[0-9]{4})-?([0-9]{2})(?:-?([0-9]{2}))?(?:[T ]([0-9]{2})(?::?([0-9]{2})(?::?([0-9]{2})(?:[.,]([0-9]+))?)?)?)?(Z|[+-][0-9]{2}(?::?[0-9]{2})?)?$" s))
  (and m
       (let* ([num (lambda (i) (let ([v (list-ref m i)]) (and v (string->number v))))]
              [zone (list-ref m 8)]
              [off (cond [(not zone) '()]
                         [(equal? zone "Z") 0]
                         [else (let ([z (regexp-match #px"([+-])([0-9]{2}):?([0-9]{2})?" zone)])
                                 (* (if (equal? (cadr z) "-") -1 1)
                                    (+ (* 3600 (string->number (caddr z)))
                                       (* 60 (if (cadddr z) (string->number (cadddr z)) 0)))))])]
              [sec (num 6)]
              [frac (list-ref m 7)])
         (list (if (and sec frac)
                   (let ([hz (expt 10 (string-length frac))])
                     (cons (+ (* sec hz) (string->number frac)) hz))
                   (or sec '()))
               (or (num 5) (if (num 4) 0 '())) (or (num 4) '())
               (or (num 3) '()) (num 2) (num 1)
               '() (if (null? off) -1 '()) off))))

(define (month-of word)
  (for/first ([name (in-vector month-names)] [i (in-naturals 1)]
              #:when (and (>= (string-length word) 3)
                          (string-prefix? (string-downcase name) (string-downcase word))))
    i))
(define (weekday-of word)
  (for/first ([name (in-vector day-names)] [i (in-naturals)]
              #:when (and (>= (string-length word) 3)
                          (string-prefix? (string-downcase name) (string-downcase word))))
    i))

(define (legacy-parse s)
  (define sec '()) (define mi '()) (define h '()) (define d '()) (define mo '()) (define y '())
  (define dow '()) (define off '()) (define pm #f)
  (for ([tok (in-list (string-split s #px"[ \t\n,]+"))] #:unless (string=? tok ""))
    (define low (string-downcase tok))
    (cond
      [(regexp-match #px"^([0-9]{1,2}):([0-9]{2})(?::([0-9]{2}))?$" tok)
       => (lambda (m) (set! h (string->number (cadr m))) (set! mi (string->number (caddr m)))
            (set! sec (if (cadddr m) (string->number (cadddr m)) 0)))]
      [(regexp-match #px"^([0-9]{4})[-/]([0-9]{1,2})[-/]([0-9]{1,2})$" tok)
       => (lambda (m) (set! y (string->number (cadr m))) (set! mo (string->number (caddr m)))
            (set! d (string->number (cadddr m))))]
      [(regexp-match #px"^([0-9]{1,2})/([0-9]{1,2})/([0-9]{2,4})$" tok)
       => (lambda (m) (set! mo (string->number (cadr m))) (set! d (string->number (caddr m)))
            (set! y (string->number (cadddr m))))]
      [(regexp-match #px"^([+-])([0-9]{2}):?([0-9]{2})$" tok)
       => (lambda (m) (set! off (* (if (equal? (cadr m) "-") -1 1)
                                   (+ (* 3600 (string->number (caddr m))) (* 60 (string->number (cadddr m)))))))]
      [(hash-ref zone-names low #f) => (lambda (o) (set! off o))]
      [(member low '("am" "a.m.")) (set! pm 'am)]
      [(member low '("pm" "p.m.")) (set! pm 'pm)]
      [(and (null? mo) (regexp-match? #px"^[a-zA-Z]+\\.?$" tok) (month-of (string-trim tok ".")))
       => (lambda (m) (set! mo m))]
      [(and (regexp-match? #px"^[a-zA-Z]+\\.?$" tok) (weekday-of (string-trim tok "."))) => (lambda (w) (set! dow w))]
      [(regexp-match? #px"^[0-9]+$" tok)
       (define v (string->number tok))
       (cond [(and (null? d) (<= 1 v 31) (< (string-length tok) 3)) (set! d v)]
             [(and (null? y) (>= (string-length tok) 3)) (set! y v)]
             [(null? y) (set! y v)]
             [else (void)])]
      [else (void)]))
  (when (and pm (not (null? h)))
    (set! h (cond [(and (eq? pm 'pm) (< h 12)) (+ h 12)]
                  [(and (eq? pm 'am) (= h 12)) 0]
                  [else h])))
  (list sec mi h d mo y dow -1 off))

(defprim (parse-time-string s [_form '()])
  (or (iso8601 (string-trim s)) (legacy-parse s)))
(defprim (iso8601-parse s [_form '()])
  (or (iso8601 (string-trim s))
      (signal 'wrong-type-argument (list (format "Invalid ISO 8601 date: ~a" s)))))
(defprim (iso8601-valid-p s) (bool (iso8601 (string-trim s))))
(defprim (parse-iso8601-time-string s [_form '()])
  (define p (iso8601 (string-trim s)))
  (if p
      (seconds->list (encode (field-seconds (car p)) (if (null? (cadr p)) 0 (cadr p))
                             (if (null? (caddr p)) 0 (caddr p)) (if (null? (cadddr p)) 1 (cadddr p))
                             (list-ref p 4) (list-ref p 5) (list-ref p 8)))
      '()))

(defprim (days-between a b)
  (define (days s) (let ([p (parse-time-string-value s)])
                     (days-from-civil (list-ref p 5) (list-ref p 4) (list-ref p 3))))
  (- (days a) (days b)))
(define (parse-time-string-value s) (or (iso8601 (string-trim s)) (legacy-parse s)))
(defprim (date-to-time s)
  (define p (parse-time-string-value s))
  (define (or0 v) (if (null? v) 0 v))
  (seconds->list (encode (field-seconds (car p)) (or0 (cadr p)) (or0 (caddr p))
                         (if (null? (cadddr p)) 1 (cadddr p))
                         (if (null? (list-ref p 4)) 1 (list-ref p 4))
                         (if (null? (list-ref p 5)) 1970 (list-ref p 5))
                         (list-ref p 8))))
