/**
 * GitQuay Bundled Jira Task Tracker Provider (v2 Contract)
 *
 * Configuration in <Repo>/gitquay.json (or legacy dgs.json):
 * {
 *   "taskTracker": {
 *     "type": "jira",
 *     "helpUrl": "https://id.atlassian.com/manage-profile/security/api-tokens",
 *     "config": {
 *       "baseUrl": "https://your-studio.atlassian.net",
 *       "projectKey": "PROJ",
 *       "jql": "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC",
 *       "apiVersion": "2",
 *       "branchPrefix": "feature/",
 *       "commitPrefixTemplate": "{key} #comment "
 *     },
 *     "userSettings": [
 *       { "key": "email", "label": "Jira Email", "secret": false, "required": true },
 *       { "key": "apiToken", "label": "API Token", "secret": true, "required": true }
 *     ]
 *   }
 * }
 */

(function () {
  "use strict";

  function readConfigString(config, keys) {
    if (!config || typeof config !== "object") return "";
    for (var i = 0; i < keys.length; i++) {
      var val = config[keys[i]];
      if (typeof val === "string" && val.trim().length > 0) {
        return val.trim();
      }
    }
    return "";
  }

  function readUserSettingString(settings, keys) {
    if (!settings || typeof settings !== "object") return "";
    for (var i = 0; i < keys.length; i++) {
      var val = settings[keys[i]];
      if (typeof val === "string" && val.trim().length > 0) {
        return val.trim();
      }
    }
    return "";
  }

  function getBaseUrl(ctx) {
    var raw = readConfigString(ctx && ctx.config, [
      "baseUrl",
      "BaseUrl",
      "url",
      "Url",
      "jiraUrl",
      "JiraUrl",
    ]);
    return raw.replace(/\/+$/, "");
  }

  function isJiraCloud(baseUrl, config) {
    var deployment = readConfigString(config, [
      "deploymentType",
      "DeploymentType",
      "deployment",
      "Deployment",
    ]).toLowerCase();
    if (deployment === "cloud") return true;
    if (deployment === "datacenter" || deployment === "server" || deployment === "dc") {
      return false;
    }

    var searchMode = readConfigString(config, ["searchMode", "SearchMode"]).toLowerCase();
    if (searchMode === "jql" || searchMode === "cloud" || searchMode === "token") return true;
    if (searchMode === "legacy" || searchMode === "offset") return false;

    if (typeof baseUrl === "string" && /^https?:\/\/[^/]*\.atlassian\.net(?:[:/]|$)/i.test(baseUrl)) {
      return true;
    }

    var explicitVer = readConfigString(config, ["apiVersion", "ApiVersion"]);
    return explicitVer === "3";
  }

  function getApiVersion(ctx) {
    var ver = readConfigString(ctx && ctx.config, ["apiVersion", "ApiVersion"]);
    if (ver === "3") return "3";
    if (ver === "2") return "2";
    return isJiraCloud(getBaseUrl(ctx), ctx && ctx.config) ? "3" : "2";
  }

  function getProjectKey(ctx) {
    return readConfigString(ctx && ctx.config, [
      "projectKey",
      "ProjectKey",
      "project",
      "Project",
    ]);
  }

  function buildAuthHeaders(ctx) {
    var headers = {
      Accept: "application/json",
    };
    var settings = (ctx && ctx.userSettings) || {};
    var token = readUserSettingString(settings, [
      "apiToken",
      "ApiToken",
      "APIToken", // TODO(remove-2027-12): DGS Jira credential key.
      "token",
      "Token",
      "pat",
      "PAT",
      "password",
      "Password",
    ]);
    var email =
      readUserSettingString(settings, [
        "email",
        "Email",
        "username",
        "Username",
        "user",
        "User",
      ]) || (ctx && typeof ctx.userEmail === "string" ? ctx.userEmail.trim() : "");

    var authType = readUserSettingString(settings, ["authType", "AuthType"]).toLowerCase() ||
      readConfigString(ctx && ctx.config, ["authType", "AuthType"]).toLowerCase();

    if (token) {
      if (authType === "bearer" || (!email && authType !== "basic")) {
        headers.Authorization = "Bearer " + token;
      } else {
        headers.Authorization = "Basic " + btoa(email + ":" + token);
      }
    }
    return headers;
  }

  function mapStatusCategory(statusObj, config) {
    var statusName = (statusObj && statusObj.name ? String(statusObj.name) : "").trim();
    var lowerName = statusName.toLowerCase();

    if (config && config.statusCategoryMap && typeof config.statusCategoryMap === "object") {
      if (typeof config.statusCategoryMap[statusName] === "string") {
        return config.statusCategoryMap[statusName];
      }
      if (typeof config.statusCategoryMap[lowerName] === "string") {
        return config.statusCategoryMap[lowerName];
      }
    }

    if (lowerName.indexOf("block") !== -1 || lowerName.indexOf("hold") !== -1) {
      return "blocked";
    }
    if (lowerName.indexOf("review") !== -1 || lowerName.indexOf("pr") === 0) {
      return "review";
    }
    if (
      lowerName.indexOf("test") !== -1 ||
      lowerName.indexOf("qa") !== -1 ||
      lowerName.indexOf("verify") !== -1
    ) {
      return "testing";
    }
    if (
      lowerName.indexOf("ready") !== -1 ||
      lowerName.indexOf("done") !== -1 ||
      lowerName.indexOf("closed") !== -1 ||
      lowerName.indexOf("resolved") !== -1
    ) {
      return "ready";
    }

    var catKey =
      statusObj && statusObj.statusCategory && statusObj.statusCategory.key
        ? String(statusObj.statusCategory.key).toLowerCase()
        : "";
    if (catKey === "new" || catKey === "todo") return "todo";
    if (catKey === "indeterminate") return "in_progress";
    if (catKey === "done") return "ready";

    if (
      lowerName.indexOf("progress") !== -1 ||
      lowerName.indexOf("dev") !== -1 ||
      lowerName.indexOf("active") !== -1
    ) {
      return "in_progress";
    }
    if (
      lowerName.indexOf("to do") !== -1 ||
      lowerName.indexOf("todo") !== -1 ||
      lowerName.indexOf("open") !== -1 ||
      lowerName.indexOf("backlog") !== -1
    ) {
      return "todo";
    }
    return "custom";
  }

  function extractAdfText(node) {
    if (node == null) return "";
    if (typeof node === "string") return node;
    if (Array.isArray(node)) {
      return node.map(extractAdfText).join("");
    }
    if (typeof node !== "object") return String(node);

    if (node.type === "text" && typeof node.text === "string") {
      return node.text;
    }
    if (node.type === "hardBreak") {
      return "\n";
    }
    var children = Array.isArray(node.content) ? node.content.map(extractAdfText) : [];
    var joined = children.join("");
    if (
      node.type === "paragraph" ||
      node.type === "heading" ||
      node.type === "bulletList" ||
      node.type === "orderedList" ||
      node.type === "codeBlock" ||
      node.type === "blockquote"
    ) {
      return joined + "\n";
    }
    if (node.type === "listItem") {
      return "- " + joined.replace(/\n$/, "") + "\n";
    }
    if (node.type === "taskItem") {
      var checked = node.attrs && node.attrs.state === "DONE";
      return (checked ? "- [x] " : "- [ ] ") + joined.replace(/\n$/, "") + "\n";
    }
    return joined;
  }

  function extractDescriptionText(raw) {
    if (raw == null) return null;
    if (typeof raw === "string") {
      var trimmed = raw.trim();
      return trimmed.length > 0 ? trimmed : null;
    }
    if (typeof raw === "object") {
      var text = extractAdfText(raw).trim();
      return text.length > 0 ? text : null;
    }
    return String(raw);
  }

  function extractMarkdownChecklist(description) {
    if (!description || typeof description !== "string") return [];
    var items = [];
    var lines = description.split(/\r?\n/);
    for (var i = 0; i < lines.length; i++) {
      var m = /^\s*(?:[-*]|\d+\.)\s+\[([ xX])\]\s+(.+?)\s*$/.exec(lines[i]);
      if (m) {
        items.push({
          label: m[2],
          completed: m[1].toLowerCase() === "x",
        });
      }
    }
    return items;
  }

  function extractIssueKey(branchName, projectKey) {
    if (!branchName || typeof branchName !== "string") return null;
    if (projectKey) {
      var escaped = projectKey.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      var scopedRe = new RegExp("\\b(" + escaped + "-\\d+)\\b", "i");
      var scopedMatch = scopedRe.exec(branchName);
      if (scopedMatch) {
        return scopedMatch[1].toUpperCase();
      }
    }
    var genericMatch = /(?:^|[^A-Za-z0-9])([A-Za-z][A-Za-z0-9_]+-\d+)(?:$|[^A-Za-z0-9])/.exec(
      branchName,
    );
    return genericMatch ? genericMatch[1].toUpperCase() : null;
  }

  function deriveBranchHint(key, taskType, ctx) {
    var configuredPrefix = readConfigString(ctx && ctx.config, ["branchPrefix", "BranchPrefix"]);
    if (configuredPrefix) {
      var normPrefix = configuredPrefix.endsWith("/")
        ? configuredPrefix
        : configuredPrefix + "/";
      return normPrefix + key;
    }
    var typeLower = (taskType || "").toLowerCase();
    if (typeLower.indexOf("bug") !== -1 || typeLower.indexOf("defect") !== -1) {
      return "bugfix/" + key;
    }
    if (typeLower.indexOf("hotfix") !== -1) {
      return "hotfix/" + key;
    }
    return "feature/" + key;
  }

  function extractJiraErrorMessage(res) {
    try {
      var payload = res.json();
      if (payload && typeof payload === "object") {
        var parts = [];
        if (Array.isArray(payload.errorMessages)) {
          for (var i = 0; i < payload.errorMessages.length; i++) {
            if (payload.errorMessages[i]) parts.push(String(payload.errorMessages[i]));
          }
        }
        if (payload.errors && typeof payload.errors === "object") {
          var keys = Object.keys(payload.errors);
          for (var j = 0; j < keys.length; j++) {
            parts.push(keys[j] + ": " + String(payload.errors[keys[j]]));
          }
        }
        if (parts.length > 0) {
          return parts.join("; ");
        }
      }
    } catch (_e) {
      // Fall through to status text
    }
    return "Jira API error (HTTP " + res.status + " " + (res.statusText || "") + ")".trim();
  }

  function mapJiraFieldType(meta) {
    var schema = (meta && meta.schema) || {};
    var type = (schema.type || "").toLowerCase();
    var system = (schema.system || "").toLowerCase();
    var custom = (schema.custom || "").toLowerCase();

    if (Array.isArray(meta && meta.allowedValues) && meta.allowedValues.length > 0) {
      return type === "array" ? "multi_select" : "select";
    }
    if (type === "number" || type === "integer") return "number";
    if (type === "boolean") return "boolean";
    if (type === "date" || type === "datetime") return "date";
    if (type === "user") return "user";
    if (type === "array") return "multi_select";
    if (
      system === "description" ||
      system === "environment" ||
      type === "doc" ||
      type === "adf" ||
      custom.indexOf("textarea") !== -1 ||
      custom.indexOf("multiline") !== -1 ||
      custom.indexOf("multi-line") !== -1 ||
      (meta && typeof meta.name === "string" && meta.name.toLowerCase().indexOf("comment") !== -1)
    ) {
      return "textarea";
    }
    return "text";
  }

  function mapJiraAllowedValues(allowedValues) {
    if (!Array.isArray(allowedValues)) return [];
    var out = [];
    for (var i = 0; i < allowedValues.length; i++) {
      var item = allowedValues[i];
      if (item == null) continue;
      if (typeof item === "string") {
        out.push({ value: item, label: item });
      } else if (typeof item === "object") {
        var value = item.id != null ? String(item.id) : item.value != null ? String(item.value) : item.name != null ? String(item.name) : "";
        var label = item.name != null ? String(item.name) : item.value != null ? String(item.value) : value;
        if (value) {
          out.push({ value: value, label: label });
        }
      }
    }
    return out;
  }

  function mapDefaultFieldValue(meta) {
    if (!meta || meta.defaultValue == null) return null;
    if (typeof meta.defaultValue === "string") return meta.defaultValue;
    if (typeof meta.defaultValue === "number" || typeof meta.defaultValue === "boolean") {
      return String(meta.defaultValue);
    }
    if (typeof meta.defaultValue === "object") {
      if (meta.defaultValue.id != null) return String(meta.defaultValue.id);
      if (meta.defaultValue.value != null) return String(meta.defaultValue.value);
      if (meta.defaultValue.name != null) return String(meta.defaultValue.name);
    }
    return null;
  }

  function mapJiraIssuesToTasks(issues, branchField, baseUrl, ctx) {
    var mapped = [];
    for (var i = 0; i < issues.length; i++) {
      var issue = issues[i];
      if (!issue || !issue.key) continue;
      var fields = issue.fields || {};
      var status = fields.status || {};
      var issueType =
        fields.issuetype && fields.issuetype.name ? String(fields.issuetype.name) : null;
      var priority =
        fields.priority && fields.priority.name ? String(fields.priority.name) : null;
      var customBranch =
        branchField && typeof fields[branchField] === "string" && fields[branchField].trim()
          ? fields[branchField].trim()
          : null;

      mapped.push({
        key: String(issue.key),
        title: fields.summary ? String(fields.summary) : null,
        taskType: issueType,
        branchHint: customBranch || deriveBranchHint(String(issue.key), issueType, ctx),
        statusLabel: status.name ? String(status.name) : "Unknown",
        statusCategory: mapStatusCategory(status, ctx && ctx.config),
        priority: priority,
        url: baseUrl + "/browse/" + encodeURIComponent(String(issue.key)),
      });
    }
    return mapped;
  }

  function fetchTasksCloudJql(baseUrl, apiVersion, headers, jql, pageSize, fieldsParam, branchField, ctx) {
    var tasks = [];
    var nextPageToken = null;
    var maxPages = 10;

    for (var page = 0; page < maxPages; page++) {
      var query = {
        jql: jql,
        maxResults: pageSize,
        fields: fieldsParam,
      };
      if (nextPageToken) {
        query.nextPageToken = nextPageToken;
      }

      var res = ctx.http.request({
        method: "GET",
        url: baseUrl + "/rest/api/" + apiVersion + "/search/jql",
        headers: headers,
        query: query,
      });

      if (!res.ok) {
        throw new Error(extractJiraErrorMessage(res));
      }

      var data = res.json();
      var issues = Array.isArray(data && data.issues) ? data.issues : [];
      var batch = mapJiraIssuesToTasks(issues, branchField, baseUrl, ctx);
      for (var b = 0; b < batch.length; b++) {
        tasks.push(batch[b]);
      }

      var token =
        data && typeof data.nextPageToken === "string" && data.nextPageToken.trim().length > 0
          ? data.nextPageToken.trim()
          : null;
      if (data && data.isLast === true) {
        break;
      }
      if (!token || issues.length === 0) {
        break;
      }
      nextPageToken = token;
    }

    return tasks;
  }

  function fetchTasks(ctx) {
    var baseUrl = getBaseUrl(ctx);
    if (!baseUrl) {
      throw new Error("Jira baseUrl is not configured in gitquay.json taskTracker.config.baseUrl");
    }
    var cloudMode = isJiraCloud(baseUrl, ctx && ctx.config);
    var apiVersion = getApiVersion(ctx);
    var projectKey = getProjectKey(ctx);
    var customJql = readConfigString(ctx && ctx.config, ["jql", "JQL"]);
    var jql =
      customJql ||
      (projectKey
        ? "project = " + projectKey + " AND assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC"
        : "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC");

    var maxResultsRaw = ctx && ctx.config && Number(ctx.config.maxResults);
    var pageSize =
      Number.isFinite(maxResultsRaw) && maxResultsRaw > 0
        ? Math.min(Math.floor(maxResultsRaw), 100)
        : 50;
    var branchField = readConfigString(ctx && ctx.config, ["branchField", "BranchField"]);

    var fieldsParam = "summary,status,issuetype,priority,assignee,labels";
    if (branchField) {
      fieldsParam += "," + branchField;
    }

    var headers = buildAuthHeaders(ctx);

    if (cloudMode) {
      return fetchTasksCloudJql(
        baseUrl,
        apiVersion,
        headers,
        jql,
        pageSize,
        fieldsParam,
        branchField,
        ctx,
      );
    }

    var tasks = [];
    var startAt = 0;
    var maxPages = 10;

    for (var page = 0; page < maxPages; page++) {
      var res = ctx.http.request({
        method: "GET",
        url: baseUrl + "/rest/api/" + apiVersion + "/search",
        headers: headers,
        query: {
          jql: jql,
          startAt: startAt,
          maxResults: pageSize,
          fields: fieldsParam,
        },
      });

      // Fallback to Cloud /rest/api/3/search/jql when a custom-domain Cloud site returns 410 Gone.
      if (res.status === 410 && page === 0) {
        return fetchTasksCloudJql(
          baseUrl,
          "3",
          headers,
          jql,
          pageSize,
          fieldsParam,
          branchField,
          ctx,
        );
      }

      if (!res.ok) {
        throw new Error(extractJiraErrorMessage(res));
      }

      var data = res.json();
      var issues = Array.isArray(data && data.issues) ? data.issues : [];
      var batch = mapJiraIssuesToTasks(issues, branchField, baseUrl, ctx);
      for (var b = 0; b < batch.length; b++) {
        tasks.push(batch[b]);
      }

      var total = typeof data.total === "number" ? data.total : issues.length;
      startAt += issues.length;
      if (issues.length === 0 || startAt >= total || issues.length < pageSize) {
        break;
      }
    }

    return tasks;
  }

  function getTaskUrlForBranch(branchName, ctx) {
    var baseUrl = getBaseUrl(ctx);
    if (!baseUrl) return null;
    var key = extractIssueKey(branchName, getProjectKey(ctx));
    if (!key) return null;
    return baseUrl + "/browse/" + encodeURIComponent(key);
  }

  function getTaskDetails(key, ctx) {
    var baseUrl = getBaseUrl(ctx);
    if (!baseUrl) {
      throw new Error("Jira baseUrl is not configured in gitquay.json taskTracker.config.baseUrl");
    }
    var apiVersion = getApiVersion(ctx);
    var headers = buildAuthHeaders(ctx);
    var res = ctx.http.request({
      method: "GET",
      url: baseUrl + "/rest/api/" + apiVersion + "/issue/" + encodeURIComponent(key),
      headers: headers,
      query: {
        fields: "summary,description,status,issuetype,assignee,reporter,priority,labels,subtasks,issuelinks,comment",
      },
    });

    if (!res.ok) {
      throw new Error(extractJiraErrorMessage(res));
    }

    var issue = res.json();
    var fields = (issue && issue.fields) || {};
    var status = fields.status || {};
    var description = extractDescriptionText(fields.description);

    var checklist = [];
    if (Array.isArray(fields.subtasks)) {
      for (var i = 0; i < fields.subtasks.length; i++) {
        var sub = fields.subtasks[i];
        var subFields = (sub && sub.fields) || {};
        var subCat = mapStatusCategory(subFields.status, ctx && ctx.config);
        checklist.push({
          label: (sub.key ? sub.key + ": " : "") + (subFields.summary || ""),
          completed: subCat === "ready",
        });
      }
    }
    var mdChecklist = extractMarkdownChecklist(description);
    for (var j = 0; j < mdChecklist.length; j++) {
      checklist.push(mdChecklist[j]);
    }

    var links = [
      {
        label: String(issue.key || key),
        url: baseUrl + "/browse/" + encodeURIComponent(String(issue.key || key)),
        kind: "issue",
      },
    ];
    if (Array.isArray(fields.issuelinks)) {
      for (var k = 0; k < fields.issuelinks.length; k++) {
        var link = fields.issuelinks[k];
        var linked = (link && (link.outwardIssue || link.inwardIssue)) || null;
        if (linked && linked.key) {
          var rel =
            link.outwardIssue && link.type && link.type.outward
              ? link.type.outward
              : link.inwardIssue && link.type && link.type.inward
                ? link.type.inward
                : "related";
          var linkedSummary =
            linked.fields && linked.fields.summary ? " — " + linked.fields.summary : "";
          links.push({
            label: rel + ": " + linked.key + linkedSummary,
            url: baseUrl + "/browse/" + encodeURIComponent(String(linked.key)),
            kind: rel,
          });
        }
      }
    }

    var comments = [];
    var rawComments =
      fields.comment && Array.isArray(fields.comment.comments) ? fields.comment.comments : [];
    for (var c = 0; c < rawComments.length; c++) {
      var item = rawComments[c];
      if (!item) continue;
      var bodyText = extractDescriptionText(item.body);
      if (!bodyText) continue;
      comments.push({
        id: item.id != null ? String(item.id) : null,
        author:
          item.author && (item.author.displayName || item.author.name)
            ? String(item.author.displayName || item.author.name)
            : null,
        body: bodyText,
        createdAt: item.created ? String(item.created) : null,
      });
    }

    return {
      key: String(issue.key || key),
      title: fields.summary ? String(fields.summary) : null,
      description: description,
      statusLabel: status.name ? String(status.name) : null,
      statusCategory: mapStatusCategory(status, ctx && ctx.config),
      taskType: fields.issuetype && fields.issuetype.name ? String(fields.issuetype.name) : null,
      assignee:
        fields.assignee && (fields.assignee.displayName || fields.assignee.name)
          ? String(fields.assignee.displayName || fields.assignee.name)
          : null,
      reporter:
        fields.reporter && (fields.reporter.displayName || fields.reporter.name)
          ? String(fields.reporter.displayName || fields.reporter.name)
          : null,
      priority: fields.priority && fields.priority.name ? String(fields.priority.name) : null,
      url: baseUrl + "/browse/" + encodeURIComponent(String(issue.key || key)),
      labels: Array.isArray(fields.labels) ? fields.labels.map(String) : [],
      checklist: checklist,
      links: links,
      comments: comments,
    };
  }

  function getTransitions(key, ctx) {
    var baseUrl = getBaseUrl(ctx);
    if (!baseUrl) {
      throw new Error("Jira baseUrl is not configured in gitquay.json taskTracker.config.baseUrl");
    }
    var apiVersion = getApiVersion(ctx);
    var headers = buildAuthHeaders(ctx);
    var res = ctx.http.request({
      method: "GET",
      url: baseUrl + "/rest/api/" + apiVersion + "/issue/" + encodeURIComponent(key) + "/transitions",
      headers: headers,
      query: {
        expand: "transitions.fields",
      },
    });

    if (!res.ok) {
      throw new Error(extractJiraErrorMessage(res));
    }

    var data = res.json();
    var transitions = Array.isArray(data && data.transitions) ? data.transitions : [];
    var out = [];

    for (var i = 0; i < transitions.length; i++) {
      var tr = transitions[i];
      if (!tr || tr.id == null) continue;
      var target = tr.to || {};
      var fieldDescriptors = [];

      if (tr.fields && typeof tr.fields === "object") {
        var fieldIds = Object.keys(tr.fields);
        for (var j = 0; j < fieldIds.length; j++) {
          var fieldId = fieldIds[j];
          var meta = tr.fields[fieldId] || {};
          fieldDescriptors.push({
            id: fieldId,
            label: meta.name ? String(meta.name) : fieldId,
            type: mapJiraFieldType(meta),
            required: Boolean(meta.required),
            options: mapJiraAllowedValues(meta.allowedValues),
            defaultValue: mapDefaultFieldValue(meta),
          });
        }
      }

      out.push({
        id: String(tr.id),
        name: tr.name ? String(tr.name) : String(tr.id),
        targetStatus: target.name ? String(target.name) : null,
        targetCategory: mapStatusCategory(target, ctx && ctx.config),
        fields: fieldDescriptors,
      });
    }

    return out;
  }

  function buildAdfDocument(text) {
    if (text && typeof text === "object" && text.type === "doc") {
      return text;
    }
    var lines = String(text == null ? "" : text).split(/\r?\n/);
    var content = [];
    for (var i = 0; i < lines.length; i++) {
      var line = lines[i];
      if (line.length > 0) {
        content.push({
          type: "paragraph",
          content: [{ type: "text", text: line }],
        });
      } else {
        content.push({
          type: "paragraph",
          content: [],
        });
      }
    }
    if (content.length === 0) {
      content.push({ type: "paragraph", content: [] });
    }
    return {
      type: "doc",
      version: 1,
      content: content,
    };
  }

  function isJiraRichTextField(fieldId, meta) {
    var idLower = String(fieldId || "").toLowerCase();
    var schema = (meta && meta.schema) || {};
    var system = (schema.system || "").toLowerCase();
    var custom = (schema.custom || "").toLowerCase();
    var schemaType = (schema.type || "").toLowerCase();

    if (
      idLower === "description" ||
      idLower === "environment" ||
      system === "description" ||
      system === "environment"
    ) {
      return true;
    }
    if (schemaType === "doc" || schemaType === "adf") {
      return true;
    }
    if (
      custom.indexOf("textarea") !== -1 ||
      custom.indexOf("multiline") !== -1 ||
      custom.indexOf("multi-line") !== -1
    ) {
      return true;
    }
    return false;
  }

  function buildCommentBody(text, apiVersion) {
    if (apiVersion === "3") {
      return buildAdfDocument(text);
    }
    return String(text);
  }

  function formatJiraOptionObject(rawVal, allowedValues, preferValueKey) {
    if (rawVal && typeof rawVal === "object") {
      return rawVal;
    }
    var needle = String(rawVal);
    if (Array.isArray(allowedValues)) {
      for (var i = 0; i < allowedValues.length; i++) {
        var entry = allowedValues[i];
        if (!entry || typeof entry !== "object") continue;
        if (
          (entry.id != null && String(entry.id) === needle) ||
          (entry.value != null && String(entry.value) === needle) ||
          (entry.name != null && String(entry.name) === needle)
        ) {
          if (entry.id != null) return { id: String(entry.id) };
          if (entry.value != null) return { value: String(entry.value) };
          if (entry.name != null) return { name: String(entry.name) };
        }
      }
    }
    if (/^\d+$/.test(needle)) {
      return { id: needle };
    }
    return preferValueKey ? { value: needle } : { name: needle };
  }

  function formatJiraFieldValue(fieldId, rawVal, meta, apiVersion) {
    var schema = (meta && meta.schema) || {};
    var schemaType = (schema.type || "").toLowerCase();
    var schemaItems = (schema.items || "").toLowerCase();
    var allowedValues = meta && Array.isArray(meta.allowedValues) ? meta.allowedValues : null;

    if (schemaType === "number" || schemaType === "integer") {
      var parsedNum = typeof rawVal === "number" ? rawVal : Number(rawVal);
      if (Number.isFinite(parsedNum)) {
        return schemaType === "integer" ? Math.trunc(parsedNum) : parsedNum;
      }
      return rawVal;
    }

    if (schemaType === "boolean") {
      if (typeof rawVal === "boolean") return rawVal;
      var lowerBool = String(rawVal).trim().toLowerCase();
      return lowerBool === "true" || lowerBool === "1" || lowerBool === "yes";
    }

    if (schemaType === "user" || fieldId === "assignee") {
      if (rawVal && typeof rawVal === "object") return rawVal;
      return apiVersion === "3" ? { accountId: String(rawVal) } : { name: String(rawVal) };
    }

    if (schemaType === "array" || fieldId === "labels") {
      var items = Array.isArray(rawVal)
        ? rawVal
        : String(rawVal)
            .split(",")
            .map(function (s) {
              return s.trim();
            })
            .filter(Boolean);

      if (schemaItems === "user") {
        return items.map(function (u) {
          return apiVersion === "3" ? { accountId: String(u) } : { name: String(u) };
        });
      }
      if (
        schemaItems === "option" ||
        schemaItems === "component" ||
        schemaItems === "version" ||
        (allowedValues &&
          allowedValues.length > 0 &&
          typeof allowedValues[0] === "object")
      ) {
        var preferVal = schemaItems === "option";
        return items.map(function (it) {
          return formatJiraOptionObject(it, allowedValues, preferVal);
        });
      }
      return items.map(String);
    }

    if (
      schemaType === "option" ||
      schemaType === "resolution" ||
      schemaType === "priority" ||
      fieldId === "resolution" ||
      fieldId === "priority" ||
      (allowedValues &&
        allowedValues.length > 0 &&
        typeof allowedValues[0] === "object")
    ) {
      return formatJiraOptionObject(rawVal, allowedValues, schemaType === "option");
    }

    if (isJiraRichTextField(fieldId, meta)) {
      return apiVersion === "3" ? buildAdfDocument(rawVal) : String(rawVal);
    }

    return rawVal;
  }

  function fetchTransitionFieldMetadata(baseUrl, apiVersion, key, transitionId, headers, ctx) {
    try {
      var res = ctx.http.request({
        method: "GET",
        url: baseUrl + "/rest/api/" + apiVersion + "/issue/" + encodeURIComponent(key) + "/transitions",
        headers: headers,
        query: {
          expand: "transitions.fields",
        },
      });
      if (!res.ok) return {};
      var data = res.json();
      var list = Array.isArray(data && data.transitions) ? data.transitions : [];
      for (var i = 0; i < list.length; i++) {
        if (list[i] && String(list[i].id) === String(transitionId)) {
          return (list[i].fields && typeof list[i].fields === "object") ? list[i].fields : {};
        }
      }
    } catch (_e) {
      // Fallback gracefully when metadata lookup fails
    }
    return {};
  }

  function transitionTask(key, transitionId, fields, ctx) {
    var baseUrl = getBaseUrl(ctx);
    if (!baseUrl) {
      throw new Error("Jira baseUrl is not configured in gitquay.json taskTracker.config.baseUrl");
    }
    var apiVersion = getApiVersion(ctx);
    var headers = buildAuthHeaders(ctx);
    var taskUrl = baseUrl + "/browse/" + encodeURIComponent(key);

    var jiraFields = {};
    var jiraUpdate = null;

    if (fields && typeof fields === "object") {
      var keys = Object.keys(fields);
      var fieldsMeta =
        keys.length > 0
          ? fetchTransitionFieldMetadata(baseUrl, apiVersion, key, transitionId, headers, ctx)
          : {};

      for (var i = 0; i < keys.length; i++) {
        var fieldId = keys[i];
        var rawVal = fields[fieldId];
        if (rawVal === null || rawVal === undefined) continue;
        if (typeof rawVal === "string" && rawVal === "") continue;
        if (Array.isArray(rawVal) && rawVal.length === 0) continue;

        if (fieldId === "comment") {
          jiraUpdate = {
            comment: [{ add: { body: buildCommentBody(rawVal, apiVersion) } }],
          };
          continue;
        }

        var meta = fieldsMeta[fieldId] || null;
        jiraFields[fieldId] = formatJiraFieldValue(fieldId, rawVal, meta, apiVersion);
      }
    }

    var payload = {
      transition: { id: String(transitionId) },
    };
    if (Object.keys(jiraFields).length > 0) {
      payload.fields = jiraFields;
    }
    if (jiraUpdate) {
      payload.update = jiraUpdate;
    }

    var res = ctx.http.request({
      method: "POST",
      url: baseUrl + "/rest/api/" + apiVersion + "/issue/" + encodeURIComponent(key) + "/transitions",
      headers: headers,
      body: payload,
    });

    if (res.ok) {
      return {
        taskKey: key,
        transitionId: String(transitionId),
        success: true,
        taskUrl: taskUrl,
      };
    }

    if (res.status === 400) {
      var errPayload = null;
      try {
        errPayload = res.json();
      } catch (_e) {
        errPayload = null;
      }
      var fieldErrors = {};
      if (errPayload && errPayload.errors && typeof errPayload.errors === "object") {
        var errKeys = Object.keys(errPayload.errors);
        for (var eIdx = 0; eIdx < errKeys.length; eIdx++) {
          fieldErrors[errKeys[eIdx]] = String(errPayload.errors[errKeys[eIdx]]);
        }
      }
      return {
        taskKey: key,
        transitionId: String(transitionId),
        success: false,
        message: extractJiraErrorMessage(res),
        fieldErrors: fieldErrors,
        taskUrl: taskUrl,
      };
    }

    throw new Error(extractJiraErrorMessage(res));
  }

  function addComment(key, text, ctx) {
    var baseUrl = getBaseUrl(ctx);
    if (!baseUrl) {
      throw new Error("Jira baseUrl is not configured in gitquay.json taskTracker.config.baseUrl");
    }
    var apiVersion = getApiVersion(ctx);
    var headers = buildAuthHeaders(ctx);
    var res = ctx.http.request({
      method: "POST",
      url: baseUrl + "/rest/api/" + apiVersion + "/issue/" + encodeURIComponent(key) + "/comment",
      headers: headers,
      body: {
        body: buildCommentBody(text, apiVersion),
      },
    });

    if (!res.ok) {
      throw new Error(extractJiraErrorMessage(res));
    }

    var data = null;
    try {
      data = res.json();
    } catch (_e) {
      data = null;
    }

    return {
      taskKey: key,
      commentId: data && data.id != null ? String(data.id) : null,
      message: "Comment posted to " + key,
    };
  }

  function getBranchNameForTask(task, ctx) {
    if (!task || !task.key) return null;
    if (typeof task.branchHint === "string" && task.branchHint.trim().length > 0) {
      return task.branchHint.trim();
    }
    return deriveBranchHint(String(task.key), task.taskType || null, ctx);
  }

  function getCommitPrefix(branchName, task, ctx) {
    var key =
      (task && typeof task.key === "string" && task.key.trim()) ||
      extractIssueKey(branchName, getProjectKey(ctx));
    if (!key) return null;

    var template =
      readConfigString(ctx && ctx.config, ["commitPrefixTemplate", "CommitPrefixTemplate"]) ||
      "{key} #comment ";
    return template.replace(/\{key\}/g, key);
  }

  module.exports = {
    fetchTasks: fetchTasks,
    getTaskUrlForBranch: getTaskUrlForBranch,
    getTaskDetails: getTaskDetails,
    getTransitions: getTransitions,
    transitionTask: transitionTask,
    addComment: addComment,
    getBranchNameForTask: getBranchNameForTask,
    getCommitPrefix: getCommitPrefix,
  };
})();
