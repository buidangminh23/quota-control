package com.minhspark.quota;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.os.Binder;
import android.os.Bundle;
import android.util.Base64;
import org.json.JSONObject;
import org.json.JSONException;
import java.nio.charset.StandardCharsets;

public final class SnapshotProvider extends ContentProvider {
    public boolean onCreate() { return true; }

    public Bundle call(String method, String arg, Bundle extras) {
        if (Binder.getCallingUid() != 2000 || !"publish".equals(method)) throw new SecurityException();
        if (arg == null || arg.length() > 16000) throw new IllegalArgumentException();
        Context context = getContext();
        long identity = Binder.clearCallingIdentity();
        try {
            String raw = new String(Base64.decode(arg, Base64.URL_SAFE), StandardCharsets.UTF_8);
            JSONObject data = new JSONObject(raw);
            long at = data.getLong("at");
            if (at <= 0 || data.getJSONArray("accounts").length() != 4) throw new IllegalArgumentException();
            if (!context.getSharedPreferences("quota", 0).edit().putString("data", raw).commit()) throw new IllegalStateException();
            Bundle result = new Bundle();
            result.putInt("widgets", QuotaWidget.refresh(context));
            result.putLong("accepted", at);
            return result;
        } catch (JSONException e) {
            throw new IllegalArgumentException();
        } finally {
            Binder.restoreCallingIdentity(identity);
        }
    }

    public String getType(Uri uri) { return null; }
    public Cursor query(Uri uri, String[] fields, String where, String[] args, String sort) { return null; }
    public Uri insert(Uri uri, ContentValues values) { throw new UnsupportedOperationException(); }
    public int update(Uri uri, ContentValues values, String where, String[] args) { throw new UnsupportedOperationException(); }
    public int delete(Uri uri, String where, String[] args) { throw new UnsupportedOperationException(); }
}
