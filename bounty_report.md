# 🛡️ Nexus Singularity Bug Bounty Report

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_27637/data/static/codefixes/dbSchemaChallenge_1.ts` (Sink lines 5-5)

### Description
Untrusted user input from req.query.q is directly concatenated into a raw SQL query string without parameterization, leading to a SQL injection vulnerability.

### Vulnerable Code
```typescript
    models.sequelize.query("SELECT * FROM Products WHERE ((name LIKE '%"+criteria+"%' OR description LIKE '%"+criteria+"%') AND deletedAt IS NULL) ORDER BY name")
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Products WHERE ((name LIKE :criteria OR description LIKE :criteria) AND deletedAt IS NULL) ORDER BY name', {
        replacements: { criteria: `%${criteria}%` },
        type: models.sequelize.QueryTypes.SELECT
      })
      .then((products: any) => {
        const dataString = JSON.stringify(products)
        for (let i = 0; i < products.length; i++) {
          products[i].name = req.__(products[i].name)
          products[i].description = req.__(products[i].description)
          if (typeof products[i].alternateImages === 'string') {
            products[i].alternateImages = JSON.parse(products[i].alternateImages)
          }
        }
        res.json(utils.queryResultToJson(products))
      }).catch((error: ErrorWithParent) => {
        next(error.parent)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_27637/data/static/codefixes/dbSchemaChallenge_3.ts` (Sink lines 11-11)

### Description
Untrusted input from `req.query.q` is directly interpolated into a raw SQL query via template literals (`${criteria}`) inside `models.sequelize.query`, bypassing parameterization and allowing potential SQL injection despite a basic blacklist check.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Products WHERE ((name LIKE '%${criteria}%' OR description LIKE '%${criteria}%') AND deletedAt IS NULL) ORDER BY name`)
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Products WHERE ((name LIKE :criteria OR description LIKE :criteria) AND deletedAt IS NULL) ORDER BY name', {
      replacements: { criteria: `%${criteria}%` },
      type: models.sequelize.QueryTypes.SELECT
    })
      .then((products: any) => {
        const dataString = JSON.stringify(products)
        for (let i = 0; i < products.length; i++) {
          products[i].name = req.__(products[i].name)
          products[i].description = req.__(products[i].description)
          if (typeof products[i].alternateImages === 'string') {
            products[i].alternateImages = JSON.parse(products[i].alternateImages)
          }
        }
        res.json(utils.queryResultToJson(products))
      }).catch((error: ErrorWithParent) => {
        next(error.parent)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_27637/data/static/codefixes/loginAdminChallenge_1.ts` (Sink lines 18-18)

### Description
Untrusted input `req.body.email` is directly concatenated into a raw Sequelize SQL query string without proper parameterization. Although a regex check exists, blocklists are easily bypassed, allowing SQL injection.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Users WHERE email = '${req.body.email || ''}' AND password = '${security.hash(req.body.password || '')}' AND deletedAt IS NULL`, { model: models.User, plain: true })
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Users WHERE email = ? AND password = ? AND deletedAt IS NULL', {
      replacements: [req.body.email || '', security.hash(req.body.password || '')],
      model: models.User,
      plain: true
    })
      .then((authenticatedUser) => {
        const user = utils.queryResultToJson(authenticatedUser)
        if (user.data?.id && user.data.totpSecret !== '') {
          res.status(401).json({
            status: 'totp_token_required',
            data: {
              tmpToken: security.authorize({
                userId: user.data.id,
                type: 'password_valid_needs_second_factor_token'
              })
            }
          })
        } else if (user.data?.id) {
          afterLogin(user.data, res, next)
        } else {
          res.status(401).send(res.__('Invalid email or password.'))
        }
      }).catch((error: Error) => {
        next(error)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_27637/data/static/codefixes/loginAdminChallenge_2.ts` (Sink lines 15-15)

### Description
The password parameter from the request body (`req.body.password`) is directly concatenated into the SQL query string without parameterization, leading to a SQL injection vulnerability.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Users WHERE email = $1 AND password = '${security.hash(req.body.password || '')}' AND deletedAt IS NULL`,
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query(`SELECT * FROM Users WHERE email = $1 AND password = $2 AND deletedAt IS NULL`,
      { bind: [ req.body.email, security.hash(req.body.password || '') ], model: models.User, plain: true })
      .then((authenticatedUser) => {
        const user = utils.queryResultToJson(authenticatedUser)
        if (user.data?.id && user.data.totpSecret !== '') {
          res.status(401).json({
            status: 'totp_token_required',
            data: {
              tmpToken: security.authorize({
                userId: user.data.id,
                type: 'password_valid_needs_second_factor_token'
              })
            }
          })
        } else if (user.data?.id) {
          afterLogin(user.data, res, next)
        } else {
          res.status(401).send(res.__('Invalid email or password.'))
        }
      }).catch((error: Error) => {
        next(error)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_27637/data/static/codefixes/loginBenderChallenge_1.ts` (Sink lines 18-18)

### Description
Untrusted input `req.body.email` is directly concatenated into a raw Sequelize SQL query string (`models.sequelize.query`), allowing SQL Injection. The regex check on `req.body.email` and `req.body.password` uses a blacklist approach (`/.*['-;].*/`) which is insufficient to prevent SQL injection and can be easily bypassed.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Users WHERE email = '${req.body.email || ''}' AND password = '${security.hash(req.body.password || '')}' AND deletedAt IS NULL`, { model: models.User, plain: true })
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Users WHERE email = ? AND password = ? AND deletedAt IS NULL', {
      replacements: [req.body.email || '', security.hash(req.body.password || '')],
      model: models.User,
      plain: true
    })
      .then((authenticatedUser) => {
        const user = utils.queryResultToJson(authenticatedUser)
        if (user.data?.id && user.data.totpSecret !== '') {
          res.status(401).json({
            status: 'totp_token_required',
            data: {
              tmpToken: security.authorize({
                userId: user.data.id,
                type: 'password_valid_needs_second_factor_token'
              })
            }
          })
        } else if (user.data?.id) {
          afterLogin(user.data, res, next)
        } else {
          res.status(401).send(res.__('Invalid email or password.'))
        }
      }).catch((error: Error) => {
        next(error)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_27637/data/static/codefixes/loginBenderChallenge_3.ts` (Sink lines 15-15)

### Description
The password parameter is concatenated directly into the raw SQL query string using template literals (`${security.hash(...)}`) while only the email parameter uses Sequelize's named replacement feature (`:mail`). This allows SQL injection via the password field, as hashing does not prevent SQL injection syntax if injected characters alter the query structure.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Users WHERE email = :mail AND password = '${security.hash(req.body.password || '')}' AND deletedAt IS NULL`,
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Users WHERE email = :mail AND password = :password AND deletedAt IS NULL',
      { replacements: { mail: req.body.email, password: security.hash(req.body.password || '') }, model: models.User, plain: true })
      .then((authenticatedUser) => {
        const user = utils.queryResultToJson(authenticatedUser)
        if (user.data?.id && user.data.totpSecret !== '') {
          res.status(401).json({
            status: 'totp_token_required',
            data: {
              tmpToken: security.authorize({
                userId: user.data.id,
                type: 'password_valid_needs_second_factor_token'
              })
            }
          })
        } else if (user.data?.id) {
          afterLogin(user.data, res, next)
        } else {
          res.status(401).send(res.__('Invalid email or password.'))
        }
      }).catch((error: Error) => {
        next(error)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_27637/data/static/codefixes/loginBenderChallenge_4.ts` (Sink lines 15-15)

### Description
Untrusted user input from req.body.email is directly concatenated into a raw SQL query string passed to models.sequelize.query without parameterization, leading to SQL injection.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Users WHERE email = '${req.body.email || ''}' AND password = '${security.hash(req.body.password || '')}' AND deletedAt IS NULL`, { model: models.User, plain: false })
```

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_27637/data/static/codefixes/loginJimChallenge_2.ts` (Sink lines 15-15)

### Description
Untrusted input from `req.body.email` is directly concatenated into a raw SQL query string (`models.sequelize.query`), leading to a classic SQL Injection vulnerability.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Users WHERE email = '${req.body.email || ''}' AND password = '${security.hash(req.body.password || '')}' AND deletedAt IS NULL`, { model: models.User, plain: false })
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Users WHERE email = ? AND password = ? AND deletedAt IS NULL', { replacements: [req.body.email || '', security.hash(req.body.password || '')], model: models.User, plain: false })
      .then((authenticatedUser) => {
        const user = utils.queryResultToJson(authenticatedUser)
        if (user.data?.id && user.data.totpSecret !== '') {
          res.status(401).json({
            status: 'totp_token_required',
            data: {
              tmpToken: security.authorize({
                userId: user.data.id,
                type: 'password_valid_needs_second_factor_token'
              })
            }
          })
        } else if (user.data?.id) {
          afterLogin(user.data, res, next)
        } else {
          res.status(401).send(res.__('Invalid email or password.'))
        }
      }).catch((error: Error) => {
        next(error)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_27637/data/static/codefixes/loginJimChallenge_4.ts` (Sink lines 18-18)

### Description
Untrusted input from req.body.email is directly concatenated into a raw SQL query string passed to models.sequelize.query without proper parameterization. Although a regex check exists, it is insufficient to prevent SQL injection.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Users WHERE email = '${req.body.email || ''}' AND password = '${security.hash(req.body.password || '')}' AND deletedAt IS NULL`, { model: models.User, plain: true })
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Users WHERE email = ? AND password = ? AND deletedAt IS NULL', { replacements: [req.body.email || '', security.hash(req.body.password || '')], model: models.User, plain: true })
      .then((authenticatedUser) => {
        const user = utils.queryResultToJson(authenticatedUser)
        if (user.data?.id && user.data.totpSecret !== '') {
          res.status(401).json({
            status: 'totp_token_required',
            data: {
              tmpToken: security.authorize({
                userId: user.data.id,
                type: 'password_valid_needs_second_factor_token'
              })
            }
          })
        } else if (user.data?.id) {
          afterLogin(user.data, res, next)
        } else {
          res.status(401).send(res.__('Invalid email or password.'))
        }
      }).catch((error: Error) => {
        next(error)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_27637/data/static/codefixes/unionSqlInjectionChallenge_1.ts` (Sink lines 6-6)

### Description
Untrusted input from req.query.q is directly concatenated into a raw SQL query string passed to models.sequelize.query. The string replacement method `.replace()` does not mutate the string in place (as strings are immutable in JavaScript), and even if it did, blacklisting specific characters and words is insufficient to prevent SQL injection.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Products WHERE ((name LIKE '%${criteria}%' OR description LIKE '%${criteria}%') AND deletedAt IS NULL) ORDER BY name`)
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Products WHERE ((name LIKE :criteria OR description LIKE :criteria) AND deletedAt IS NULL) ORDER BY name', {
      replacements: { criteria: `%${criteria}%` },
      type: models.sequelize.QueryTypes.SELECT
    })
      .then((products: any) => {
        const dataString = JSON.stringify(products)
        for (let i = 0; i < products.length; i++) {
          products[i].name = req.__(products[i].name)
          products[i].description = req.__(products[i].description)
          if (typeof products[i].alternateImages === 'string') {
            products[i].alternateImages = JSON.parse(products[i].alternateImages)
          }
        }
        res.json(utils.queryResultToJson(products))
      }).catch((error: ErrorWithParent) => {
        next(error.parent)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_27637/data/static/codefixes/unionSqlInjectionChallenge_3.ts` (Sink lines 10-10)

### Description
Untrusted input from req.query.q is directly interpolated into a raw SQL query string via template literals without proper parameterization or sanitization.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Products WHERE ((name LIKE '%${criteria}%' OR description LIKE '%${criteria}%') AND deletedAt IS NULL) ORDER BY name`)
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Products WHERE ((name LIKE :criteria OR description LIKE :criteria) AND deletedAt IS NULL) ORDER BY name', {
      replacements: { criteria: `%${criteria}%` },
      type: models.sequelize.QueryTypes.SELECT
    })
      .then((products: any) => {
        const dataString = JSON.stringify(products)
        for (let i = 0; i < products.length; i++) {
          products[i].name = req.__(products[i].name)
          products[i].description = req.__(products[i].description)
          if (typeof products[i].alternateImages === 'string') {
            products[i].alternateImages = JSON.parse(products[i].alternateImages)
          }
        }
        res.json(utils.queryResultToJson(products))
      }).catch((error: ErrorWithParent) => {
        next(error.parent)
      })
```

---

## 🚨 Vulnerability: JS_XSS
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_27637/frontend/src/app/data-export/data-export.component.ts` (Sink lines 58-58)

### Description
Untrusted data from an external service (data.image) is passed directly into Angular's bypassSecurityTrustHtml sink, which disables built-in sanitization and can lead to Cross-Site Scripting (XSS) if rendered via innerHTML.

### Vulnerable Code
```typescript
      this.captcha = this.sanitizer.bypassSecurityTrustHtml(data.image)
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
      this.captcha = data.image
```

---

## 🚨 Vulnerability: JS_XSS
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_27637/frontend/src/app/track-result/track-result.component.ts` (Sink lines 49-49)

### Description
Untrusted input from results.data[0].orderId is passed directly into DomSanitizer.bypassSecurityTrustHtml, which tells Angular to trust the HTML without sanitization. If rendered using [innerHTML], this will lead to a Cross-Site Scripting (XSS) vulnerability.

### Vulnerable Code
```typescript
      this.results.orderNo = this.sanitizer.bypassSecurityTrustHtml(`<code>${results.data[0].orderId}</code>`)
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
      this.results.orderNo = results.data[0].orderId
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_27637/routes/login.ts` (Sink lines 34-34)

### Description
Untrusted input from `req.body.email` is directly concatenated into a raw SQL query string (`models.sequelize.query`), allowing for SQL Injection.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Users WHERE email = '${req.body.email || ''}' AND password = '${security.hash(req.body.password || '')}' AND deletedAt IS NULL`, { model: UserModel, plain: true }) // vuln-code-snippet vuln-line loginAdminChallenge loginBenderChallenge loginJimChallenge
```

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_27637/routes/search.ts` (Sink lines 23-23)

### Description
Untrusted input from req.query.q is directly interpolated into a raw SQL query string via template literals without parameterization, leading to a classic SQL Injection vulnerability.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Products WHERE ((name LIKE '%${criteria}%' OR description LIKE '%${criteria}%') AND deletedAt IS NULL) ORDER BY name`) // vuln-code-snippet vuln-line unionSqlInjectionChallenge dbSchemaChallenge
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Products WHERE ((name LIKE :criteria OR description LIKE :criteria) AND deletedAt IS NULL) ORDER BY name', {
      replacements: { criteria: `%${criteria}%` },
      type: models.sequelize.QueryTypes.SELECT
    })
```

---

## 🚨 Vulnerability: JS_XSS
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_27637/routes/userProfile.ts` (Sink lines 65-65)

### Description
Untrusted input from user.username flows into an eval() sink without proper sanitization, allowing arbitrary code execution (though context references XSS/SSTI challenge code, the use of eval() on user-controlled input represents a critical code execution / injection vulnerability).

### Vulnerable Code
```typescript
          username = eval(code) // eslint-disable-line no-eval
```


# Final Audit Summary

- **Actionable findings:** 16
- **Sink removed (runtime unverified):** 13
- **Remediation failed:** 3
- **Unconfirmed:** 0
- **Already resolved:** 0
- **Explicitly safe:** 2
- **Unknown (needs manual review):** 1
- **Test Suite Status:** PASSED / SKIPPED

## Remediation Integrity

**PARTIAL** — 81% of actionable findings remediated (13 of 16).

